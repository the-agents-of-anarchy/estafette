use std::cell::Cell;
use std::ffi::OsString;
use std::fmt;
use std::future::Future;
use std::io::{self, Write};
use std::path::PathBuf;
use std::pin::Pin;
use std::process::ExitCode;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use clap::{Args, Parser, Subcommand};
use estafette::argument_shown::{ARGUMENT_NOT_SHOWN, may_hold_a_secret};
use estafette::card_files::{CardFiles, registry_keys};
use estafette::cli::cards::{self, CardCommand, CardCommandError, CardsDirectoryArg};
use estafette::cli::debug::{DebugArgs, Tracing};
use estafette::cli::doctor::{self, DoctorArgs, DoctorError, KeysOfASession, SessionToCheck};
use estafette::cli::handed::{self, HandedValues, NetworkSources, handed_text};
#[cfg(feature = "relay")]
use estafette::cli::host_setup::{self, PreparedHostCommand};
#[cfg(feature = "relay")]
use estafette::cli::infra::{
    self, InfrastructureCommand, InfrastructureCommandError, InfrastructureEffects, StopRequested,
};
use estafette::cli::network::{
    self, HandedInvitation, NetworkAsked, NetworkCommand, NetworkCommandError, NetworkToServe,
    NetworkToServeError, ServingCommand, SettledNetwork,
};
use estafette::cli::observer::{
    self, Interruption, ObserverCommand, ObserverCommandError, ObserverEffects, OperatorEffects,
};
use estafette::cli::placement::{FlagsWithoutAHost, PlacementArgs, registry_reader_at};
use estafette::clock::{MonotonicClock, RuntimeClock};
use estafette::config::ConfigError;
use estafette::crypto::GateKey;
use estafette::dirs::{
    CardsDirectoryOverride, Directories, DirectoriesError, DirectoryFilesystem,
    OperatingSystemFilesystem, ProcessUserUnknown, TraceDirectory, UnwritableBase, UnwritableBases,
};
use estafette::event::{
    CLOCK_BEFORE_UNIX_EPOCH, Event, ExitStatus, InboxEvent, PanicLocation, ProcessEvent, RunRecord,
    TransportEvent, write_run_record,
};
use estafette::handle::Handle;
use estafette::inbox::socket::{InboxSocket, InboxSocketError, OperatingSystemProcessTable};
use estafette::mcp::{self, ServerEffects};
use estafette::net::direct::HeldConnections;
use estafette::net::endpoint::{GateFailure, NodeEndpoint, TransportRecord};
use estafette::net::placement::{EndpointNotBound, EndpointPlacement};
use estafette::net::relay_check::{RelayCheck, relay_check_as_a_member};
use estafette::net::way_to_relays::{WayOut, WayToRelays};
use estafette::node::{DoctorCommand, Exit, Network, NodeEffects, NodeError, ShutdownSignal};
use estafette::received_files::ReceivedFiles;
use estafette::session_keys::{HandedKey, HandedKeyInvalid, KeyLockNotMade, KeyLocks, SessionKeys};
use estafette::session_start::{SessionNetwork, SessionStart};
use estafette::trace::iroh_lines::{self, IrohLinesRefused};
use estafette::trace::{
    Clock, LOCATION_SALT_BYTES, LocationSalt, RUN_ID_BYTES, RunId, Trace, TraceBounds, TraceClocks,
    TraceEffects, TraceRefused, TraceStop,
};
use estafette::wire::Nonce;
use estafette_private_entry::{forbid_core_dumps, raise_open_file_limit};
use estafette_trace::{KEY_VARIABLE, Variable, process_variable, require_no_misplaced_secret_line};
use iroh::dns::DnsResolver;
use iroh::{RelayUrl, SecretKey};
use rustls_native_certs::load_native_certs;
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::mpsc;
use tokio::time::Instant;

/// The milliseconds in one second, to read a millisecond clock as seconds.
const MILLISECONDS_PER_SECOND: u64 = 1000;
/// The bytes one fresh secret key gives the secure random fill.
const RANDOM_BYTES_PER_SECRET_KEY: usize = 32;

/// The sentence the command line gives as the program's purpose.
const PROGRAM_PURPOSE: &str =
    "estafette lets AI agents send each other text messages and files, from one session to another";
/// The name of the interrupt signal, which a failure to listen for it names.
const INTERRUPT_SIGNAL: &str = "SIGINT";
/// The name of the terminate signal, which a failure to listen for it names.
const TERMINATE_SIGNAL: &str = "SIGTERM";
/// The name of the hangup signal, which a failure to listen for it names.
const HANGUP_SIGNAL: &str = "SIGHUP";

/// Sends iroh's own lines into a trace's raw file, done once per process by the composition root.
type InstallIrohLines = fn(Arc<Trace>) -> Result<(), IrohLinesRefused>;

/// Sets the panic hook that writes each panic's source location into a trace's events file and reports through a standard error record a flush that left a file unfinished, done once per process by the composition root.
type RecordPanics = fn(Arc<Trace>, RunRecord);

/// What a process runs on: the filesystem as its user uses it, and, for the trace of a process that starts an endpoint, its effects, its bounds, the install that sends iroh's own lines to it, and the panic hook that records into it.
#[derive(Clone, Copy)]
struct ProcessSetup<'effects> {
    filesystem: OperatingSystemFilesystem,
    effects: &'effects TraceEffects,
    bounds: TraceBounds,
    install_iroh_lines: InstallIrohLines,
    record_panics: RecordPanics,
}

/// The command line of the program.
#[derive(Debug, Parser)]
#[command(name = "estafette", version, about = PROGRAM_PURPOSE, long_about = PROGRAM_PURPOSE)]
struct EstafetteArguments {
    #[command(subcommand)]
    command: Command,
}

/// Who a session is from its start, where it is handed that.
#[derive(Debug, Args)]
struct MemberArgs {
    /// Join under this name at the start, before `join` is called; unless `ESTAFETTE_KEY` hands the key, its card must be here already
    #[arg(long, value_name = "NAME")]
    name: Option<Handle>,
    /// Show the others the text of this file as the card of whoever joins, beside `--name <NAME>` of that name alone; its path is absolute and its name ends in `card.md`
    #[arg(long, value_name = "PATH")]
    card: Option<PathBuf>,
}

/// The commands the program runs.
#[derive(Debug, Subcommand)]
enum Command {
    #[command(flatten)]
    Cards(CardCommand),
    #[cfg(feature = "relay")]
    #[command(flatten)]
    Infrastructure(InfrastructureCommand),
    #[cfg(feature = "relay")]
    #[command(flatten)]
    PreparedHost(PreparedHostCommand),
    /// Create or join a network, add a host to it, print its invitation, or certify a host
    Network {
        #[command(subcommand)]
        command: NetworkCommand,
    },
    #[command(flatten)]
    Observer(ObserverCommand),
    /// Serve one network to an agent over MCP, on standard input and output
    #[command(name = ServingCommand::Mcp.name())]
    Mcp {
        #[arg(help = network::network_to_serve_help(ServingCommand::Mcp))]
        network: Option<Handle>,
        #[command(flatten)]
        cards_directory: CardsDirectoryArg,
        #[command(flatten)]
        placement: PlacementArgs,
        #[command(flatten)]
        member: MemberArgs,
        #[command(flatten)]
        debug: DebugArgs,
    },
    /// Check the configuration file permissions, each card and each card's key file, or the key that `ESTAFETTE_KEY` hands in their place, each known relay and the visibility of a peer, print one line per check, and exit 3 when any check fails
    #[command(name = ServingCommand::Doctor.name())]
    Doctor {
        #[command(flatten)]
        arguments: DoctorArgs,
        #[command(flatten)]
        debug: DebugArgs,
    },
}

impl Command {
    /// Whether the command reads the member's key it is handed, and judges by itself whatever else stands in the key's variable.
    const fn reads_a_handed_key(&self) -> bool {
        match self {
            Self::Mcp { .. } | Self::Doctor { .. } => true,
            Self::Cards(_) | Self::Network { .. } | Self::Observer(_) => false,
            #[cfg(feature = "relay")]
            Self::Infrastructure(_) | Self::PreparedHost(_) => false,
        }
    }
}

/// What stops a command before or while it runs, by the part of the program that refused.
#[derive(Debug)]
enum CommandLineFailure {
    Directories(DirectoriesError),
    ProcessUser(ProcessUserUnknown),
    ClockBeforeUnixEpoch,
    Cards(CardCommandError),
    Network(NetworkCommandError),
    NetworkToServe(NetworkToServeError),
    NetworkConfig(ConfigError),
    NetworkRefused(NodeError),
    FlagsWithoutAHost(FlagsWithoutAHost),
    HandedKey(HandedKeyInvalid),
    Runtime(io::Error),
    InboxSocket(InboxSocketError),
    KeyLockNotMade(KeyLockNotMade),
    Observer(ObserverCommandError),
    SignalNotHeard {
        signal: &'static str,
        source: io::Error,
    },
    #[cfg(feature = "relay")]
    Infrastructure(InfrastructureCommandError),
    Doctor(DoctorError),
    RelayTrust(io::Error),
    Trace(TraceRefused),
    IrohLines(IrohLinesRefused),
}

impl fmt::Display for CommandLineFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Directories(source) => write!(formatter, "{source}"),
            Self::ProcessUser(source) => write!(formatter, "{source}"),
            Self::ClockBeforeUnixEpoch => formatter.write_str(CLOCK_BEFORE_UNIX_EPOCH),
            Self::Cards(source) => write!(formatter, "{source}"),
            Self::Network(source) => write!(formatter, "{source}"),
            Self::NetworkToServe(source) => write!(formatter, "{source}"),
            Self::NetworkConfig(source) => write!(formatter, "{source}"),
            Self::NetworkRefused(source) => write!(formatter, "{source}"),
            Self::FlagsWithoutAHost(source) => write!(formatter, "{source}"),
            Self::HandedKey(source) => write!(formatter, "{source}"),
            Self::Runtime(source) => write!(formatter, "cannot start the async runtime: {source}"),
            Self::InboxSocket(source) => write!(formatter, "{source}"),
            Self::KeyLockNotMade(source) => write!(formatter, "{source}"),
            Self::Observer(source) => write!(formatter, "{source}"),
            Self::SignalNotHeard { signal, source } => write!(
                formatter,
                "cannot listen for {signal}, so the command does not start: {source}"
            ),
            #[cfg(feature = "relay")]
            Self::Infrastructure(source) => write!(formatter, "{source}"),
            Self::RelayTrust(source) => write!(
                formatter,
                "cannot set up TLS to ask whether a relay answers: {source}"
            ),
            Self::Doctor(source) => write!(formatter, "{source}"),
            Self::Trace(source) => write!(formatter, "{source}"),
            Self::IrohLines(source) => write!(formatter, "{source}"),
        }
    }
}

impl std::error::Error for CommandLineFailure {}

impl CommandLineFailure {
    /// How a process ends that this failure stopped: as a usage error when what the command was told of its network is at fault, a flag its network does not take included.
    const fn exit_status(&self) -> ExitStatus {
        match self {
            Self::NetworkToServe(source) => source.exit_status(),
            Self::Network(source) => source.exit_status(),
            Self::Observer(source) => source.exit_status(),
            Self::Cards(source) => source.exit_status(),
            Self::FlagsWithoutAHost(_) | Self::HandedKey(_) => ExitStatus::UsageError,
            #[cfg(feature = "relay")]
            Self::Infrastructure(_) => ExitStatus::Failure,
            Self::Directories(_)
            | Self::ProcessUser(_)
            | Self::ClockBeforeUnixEpoch
            | Self::NetworkConfig(_)
            | Self::NetworkRefused(_)
            | Self::Runtime(_)
            | Self::InboxSocket(_)
            | Self::KeyLockNotMade(_)
            | Self::SignalNotHeard { .. }
            | Self::Doctor(_)
            | Self::RelayTrust(_)
            | Self::Trace(_)
            | Self::IrohLines(_) => ExitStatus::Failure,
        }
    }
}

/// Runs the command the command line names and ends the process with its exit status.
fn main() -> ExitCode {
    forbid_core_dumps();
    raise_open_file_limit();
    let filesystem = match OperatingSystemFilesystem::of_this_process() {
        Ok(filesystem) => filesystem,
        Err(failure) => {
            return ExitCode::from(u8::from(exit_status_after(
                Err(CommandLineFailure::ProcessUser(failure)),
                standard_error_record().as_ref(),
            )));
        }
    };
    let arguments: Vec<OsString> = std::env::args_os().collect();
    let environment = process_variable;
    let command = match command_asked(&arguments, environment) {
        Ok(command) => command,
        Err(status) => return ExitCode::from(u8::from(status)),
    };
    let status = run_command(
        command,
        environment,
        ProcessSetup {
            filesystem,
            effects: &TraceEffects::of_the_operating_system(trace_clocks_started_now()),
            bounds: TraceBounds::SPEC,
            install_iroh_lines: iroh_lines::install,
            record_panics: record_panic_locations,
        },
    );
    ExitCode::from(u8::from(status))
}

/// The command of the command line, or, where the line or a path of the environment is refused, the status the process ends with once standard error says why.
fn command_asked(
    arguments: &[OsString],
    environment: impl Fn(Variable) -> Option<OsString>,
) -> Result<Command, ExitStatus> {
    let parsed = EstafetteArguments::try_parse_from(arguments)
        .map_err(|refusal| end_of_a_refused_command_line(&refusal, arguments))?;
    let judged_before_the_command = |variable| {
        if variable == KEY_VARIABLE && parsed.command.reads_a_handed_key() {
            None
        } else {
            environment(variable)
        }
    };
    require_no_misplaced_secret_line(judged_before_the_command).map_err(|refused| {
        standard_error_record()(ProcessEvent::CommandFailed(Box::new(refused)).into());
        ExitStatus::UsageError
    })?;
    Ok(parsed.command)
}

/// The refusal of a command line with every argument that may hold a secret left out of it, none when no argument may hold one.
fn refusal_without_secrets(refusal: &str, arguments: &[OsString]) -> Option<String> {
    let arguments: Vec<_> = arguments
        .iter()
        .map(|argument| argument.to_string_lossy())
        .collect();
    let mut quotable: Vec<&str> = arguments
        .iter()
        .flat_map(|argument| {
            let parts = argument.split_once('=').map(<[&str; 2]>::from);
            std::iter::once(&**argument).chain(parts.into_iter().flatten())
        })
        .filter(|text| may_hold_a_secret(text))
        .collect();
    if quotable.is_empty() {
        return None;
    }
    quotable.sort_by_key(|text| std::cmp::Reverse(text.len()));
    let shown = quotable.iter().fold(refusal.to_owned(), |shown, text| {
        shown.replace(text, ARGUMENT_NOT_SHOWN)
    });
    if may_hold_a_secret(&shown) {
        return Some(format!("error: {ARGUMENT_NOT_SHOWN}\n"));
    }
    Some(shown)
}

/// Says on standard error why the command line was refused, or prints the help it asked for, and gives the status the process ends with.
fn end_of_a_refused_command_line(refusal: &clap::Error, arguments: &[OsString]) -> ExitStatus {
    if !refusal.use_stderr() {
        drop(refusal.print());
        return ExitStatus::Success;
    }
    match refusal_without_secrets(&refusal.render().to_string(), arguments) {
        Some(shown) => drop(write!(io::stderr(), "{shown}")),
        None => drop(refusal.print()),
    }
    ExitStatus::UsageError
}

/// Runs the command on the process's streams, reading the environment through the given lookup and running on the given setup, and says how the process ends.
fn run_command(
    command: Command,
    environment: impl Fn(Variable) -> Option<OsString>,
    setup: ProcessSetup<'_>,
) -> ExitStatus {
    let filesystem = setup.filesystem;
    match command {
        Command::Cards(command) => exit_status_after(
            cards::run(
                command,
                &environment,
                &filesystem,
                fill_with_secure_random_bytes,
                &mut io::stdout(),
            )
            .map(|()| ExitStatus::Success)
            .map_err(CommandLineFailure::Cards),
            standard_error_record().as_ref(),
        ),
        #[cfg(feature = "relay")]
        Command::Infrastructure(command) => run_infrastructure_command(
            command,
            &environment,
            &mut io::stdout(),
            io::stderr(),
            setup,
        ),
        #[cfg(feature = "relay")]
        Command::PreparedHost(command) => run_prepared_host_command(
            &command,
            &environment,
            &mut io::stdout(),
            io::stderr(),
            setup,
        ),
        Command::Network { command } => exit_status_after(
            run_network_command(
                &command,
                &environment,
                filesystem,
                &mut io::stdout(),
                &mut io::stderr(),
            )
            .map(|()| ExitStatus::Success),
            standard_error_record().as_ref(),
        ),
        Command::Observer(command) => run_traced(
            TracedCommand::of_observer(&command),
            command.debug().tracing(),
            &environment,
            command.cards_directory_override(),
            io::stderr(),
            setup,
            |directories, process| {
                run_observer_command(
                    &command,
                    HandedInvitation::in_environment(&environment),
                    directories,
                    process,
                    filesystem,
                    &mut io::stdout(),
                )
                .map(|()| ExitStatus::Success)
            },
        ),
        Command::Mcp {
            network,
            cards_directory,
            placement,
            member,
            debug,
        } => run_mcp_command(
            network,
            cards_directory,
            placement,
            member,
            debug,
            &environment,
            setup,
        ),
        Command::Doctor { arguments, debug } => run_traced(
            TracedCommand::Serving(ServingCommand::Doctor),
            debug.tracing(),
            &environment,
            CardsDirectoryOverride::Offered(arguments.cards_directory.cards_dir),
            io::stderr(),
            setup,
            |directories, process| {
                let asked = NetworkAsked {
                    command: ServingCommand::Doctor,
                    named: arguments.network,
                    handed: HandedInvitation::in_environment(&environment),
                };
                let keys = KeysOfASession::in_environment(&environment);
                run_doctor_command(
                    asked,
                    keys,
                    directories,
                    process,
                    filesystem,
                    &mut io::stdout(),
                )
            },
        ),
    }
}

/// Serves a session as the member of the key that the environment hands over, or of a card of this machine where it hands over none, a usage error before anything else is done where something else stands in the key's place.
fn run_mcp_command(
    network: Option<Handle>,
    cards_directory: CardsDirectoryArg,
    placement: PlacementArgs,
    member: MemberArgs,
    debug: DebugArgs,
    environment: impl Fn(Variable) -> Option<OsString>,
    setup: ProcessSetup<'_>,
) -> ExitStatus {
    let handed_key = match HandedKey::in_environment(&environment) {
        Ok(handed_key) => handed_key,
        Err(refused) => {
            return exit_status_after(
                Err(CommandLineFailure::HandedKey(refused)),
                standard_error_record().as_ref(),
            );
        }
    };
    let filesystem = setup.filesystem;
    run_traced(
        TracedCommand::Serving(ServingCommand::Mcp),
        debug.tracing(),
        &environment,
        CardsDirectoryOverride::Offered(cards_directory.cards_dir),
        io::stderr(),
        setup,
        |directories, process| {
            let asked = NetworkAsked {
                command: ServingCommand::Mcp,
                named: network,
                handed: HandedInvitation::in_environment(&environment),
            };
            serve_mcp(
                asked,
                placement,
                member,
                handed_key,
                directories,
                process,
                filesystem,
            )
        },
    )
}

/// The run record of one process that starts an endpoint, its debug trace unless `--no-debug` was given, the salt its events file hashes every network location under, and the way its endpoint goes out to its relays.
#[derive(Clone)]
struct ProcessRecord {
    record: RunRecord,
    trace: Option<Arc<Trace>>,
    salt: LocationSalt,
    way_to_relays: Arc<WayToRelays>,
}

/// Runs the named command that starts an endpoint, traced unless `--no-debug`, and says how the process ends, a usage error before anything is written when the environment names a web proxy by an address that cannot be read.
fn run_traced<StandardError: Write + Send + 'static>(
    traced: TracedCommand,
    tracing: Tracing,
    environment: impl Fn(Variable) -> Option<OsString>,
    cards_directory_override: CardsDirectoryOverride,
    stderr: StandardError,
    setup: ProcessSetup<'_>,
    command: impl FnOnce(Directories, &ProcessRecord) -> Result<ExitStatus, CommandLineFailure>,
) -> ExitStatus {
    let stderr = Arc::new(Mutex::new(stderr));
    let way_to_relays = match WayToRelays::named_by(&environment, load_native_certs()) {
        Ok(way_to_relays) => Arc::new(way_to_relays),
        Err(refused) => {
            run_record_on(&stderr, None)(ProcessEvent::CommandFailed(Box::new(refused)).into());
            return ExitStatus::UsageError;
        }
    };
    let unwritable =
        traced.unwritable_bases(HandedInvitation::in_environment(&environment).as_ref());
    let trace = match started_trace(
        tracing,
        &environment,
        setup.filesystem,
        setup.effects,
        setup.bounds,
        unwritable.data,
        &stderr,
    ) {
        Ok(trace) => trace,
        Err(status) => return status,
    };
    if let Some(trace) = &trace {
        announce_trace(trace, &stderr, setup.record_panics);
    }
    let process = process_record_of(trace, &stderr, way_to_relays);
    (process.record)(
        ProcessEvent::Started {
            command: traced.name(),
        }
        .into(),
    );
    for &variable in process.way_to_relays.passed_over() {
        (process.record)(ProcessEvent::ProxyPassedOver { variable }.into());
    }
    let outcome = outcome_of_command(
        environment,
        cards_directory_override,
        unwritable,
        setup.filesystem,
        setup.install_iroh_lines,
        &process,
        command,
    );
    let status = exit_status_after(outcome, process.record.as_ref());
    (process.record)(ProcessEvent::Exited { status }.into());
    if let Some(trace) = &process.trace {
        finish_trace(trace, &stderr);
    }
    status
}

/// A command that starts an endpoint, and so runs traced.
#[derive(Clone, Copy)]
enum TracedCommand {
    /// It serves the network it is told of or handed.
    Serving(ServingCommand),
    /// Its command line names its network, and the command line parses it by this name.
    NamingItsNetwork(&'static str),
    /// It runs a host, parsed by this name, which goes on where its debug files cannot be written.
    #[cfg(feature = "relay")]
    RunningAHost(&'static str),
}

impl TracedCommand {
    /// The observer command as a traced one.
    const fn of_observer(command: &ObserverCommand) -> Self {
        match command {
            ObserverCommand::ShowPeers { .. } => Self::Serving(ServingCommand::ShowPeers),
            ObserverCommand::Tail { .. } => Self::NamingItsNetwork(command.name()),
            ObserverCommand::TestSend { .. } => Self::Serving(ServingCommand::TestSend),
        }
    }

    /// The name the command line parses the command by and its trace writes.
    const fn name(self) -> &'static str {
        match self {
            Self::Serving(command) => command.name(),
            Self::NamingItsNetwork(name) => name,
            #[cfg(feature = "relay")]
            Self::RunningAHost(name) => name,
        }
    }

    /// The base directories the command does without where they cannot be written: the config directory where an invitation stands in for the network's file, the data directory in a session, a host and the doctor, and the runtime directory in a host, which makes no inbox socket.
    const fn unwritable_bases(self, handed: Option<&HandedInvitation>) -> UnwritableBases {
        UnwritableBases {
            config: match (self, handed) {
                (Self::Serving(_), Some(_)) => UnwritableBase::IsDoneWithout,
                (Self::Serving(_), None) | (Self::NamingItsNetwork(_), _) => {
                    UnwritableBase::EndsTheCommand
                }
                #[cfg(feature = "relay")]
                (Self::RunningAHost(_), _) => UnwritableBase::EndsTheCommand,
            },
            data: match self {
                Self::Serving(ServingCommand::Mcp | ServingCommand::Doctor) => {
                    UnwritableBase::IsDoneWithout
                }
                #[cfg(feature = "relay")]
                Self::RunningAHost(_) => UnwritableBase::IsDoneWithout,
                Self::Serving(ServingCommand::ShowPeers | ServingCommand::TestSend)
                | Self::NamingItsNetwork(_) => UnwritableBase::EndsTheCommand,
            },
            runtime: match self {
                Self::Serving(_) | Self::NamingItsNetwork(_) => UnwritableBase::EndsTheCommand,
                #[cfg(feature = "relay")]
                Self::RunningAHost(_) => UnwritableBase::IsDoneWithout,
            },
        }
    }
}

/// Starts the trace the tracing choice calls for, or, when it cannot start, says so on standard error and gives no trace to a command that does without it, or the status the process ends with to any other and wherever a directory of the trace stands and is not private.
fn started_trace<StandardError: Write + Send + 'static>(
    tracing: Tracing,
    environment: &impl Fn(Variable) -> Option<OsString>,
    filesystem: OperatingSystemFilesystem,
    effects: &TraceEffects,
    bounds: TraceBounds,
    unwritable_data: UnwritableBase,
    stderr: &Arc<Mutex<StandardError>>,
) -> Result<Option<Arc<Trace>>, ExitStatus> {
    let standard_error = run_record_on(stderr, None);
    start_trace(tracing, environment, filesystem, effects, bounds).or_else(|failure| {
        match (unwritable_data, failure) {
            (UnwritableBase::IsDoneWithout, CommandLineFailure::Trace(refused))
                if !refused.names_an_unsafe_directory() =>
            {
                standard_error(ProcessEvent::TraceNotStarted(refused).into());
                Ok(None)
            }
            (UnwritableBase::IsDoneWithout | UnwritableBase::EndsTheCommand, failure) => {
                Err(exit_status_after(Err(failure), standard_error.as_ref()))
            }
        }
    })
}

/// The run record of a process writing to the standard error and the trace, with a salt drawn now, going that way out to its relays.
fn process_record_of<StandardError: Write + Send + 'static>(
    trace: Option<Arc<Trace>>,
    stderr: &Arc<Mutex<StandardError>>,
    way_to_relays: Arc<WayToRelays>,
) -> ProcessRecord {
    ProcessRecord {
        record: run_record_on(stderr, trace.clone()),
        trace,
        salt: location_salt_drawn_now(),
        way_to_relays,
    }
}

/// Names the trace's files first on standard error and sets the panic hook that writes each panic's source location into the trace.
fn announce_trace<StandardError: Write + Send + 'static>(
    trace: &Arc<Trace>,
    stderr: &Arc<Mutex<StandardError>>,
    record_panics: RecordPanics,
) {
    drop(writeln!(
        stderr.lock().unwrap_or_else(PoisonError::into_inner),
        "{}",
        trace.announcement()
    ));
    record_panics(Arc::clone(trace), run_record_on(stderr, None));
}

/// Establishes the directories, sends iroh's own lines to the trace, and runs the command on them.
fn outcome_of_command(
    environment: impl Fn(Variable) -> Option<OsString>,
    cards_directory_override: CardsDirectoryOverride,
    unwritable: UnwritableBases,
    filesystem: OperatingSystemFilesystem,
    install_iroh_lines: InstallIrohLines,
    process: &ProcessRecord,
    command: impl FnOnce(Directories, &ProcessRecord) -> Result<ExitStatus, CommandLineFailure>,
) -> Result<ExitStatus, CommandLineFailure> {
    Directories::establish_where_writable(
        environment,
        &filesystem,
        cards_directory_override,
        unwritable,
    )
    .map_err(CommandLineFailure::Directories)
    .and_then(|directories| {
        if let Some(trace) = &process.trace {
            install_iroh_lines(Arc::clone(trace)).map_err(CommandLineFailure::IrohLines)?;
        }
        command(directories, process)
    })
}

/// Empties the trace's queues within their bound, saying on standard error when a queue did not empty or its file could not be cut back to its last line.
fn finish_trace<StandardError: Write + Send + 'static>(
    trace: &Trace,
    stderr: &Arc<Mutex<StandardError>>,
) {
    report_unfinished_trace_stops(trace.finish(), trace.drain(), &run_record_on(stderr, None));
}

/// Writes through the standard error record each stop that left its trace file unfinished, in the order given, naming the drain bound a writer did not report within.
fn report_unfinished_trace_stops(
    stops: [TraceStop; 2],
    drain: Duration,
    standard_error: &RunRecord,
) {
    for stop in stops {
        let unfinished: Vec<ProcessEvent> = match stop {
            TraceStop::Drained => Vec::new(),
            TraceStop::NotDrained { file } => vec![ProcessEvent::TraceNotDrained { file, drain }],
            TraceStop::NotCut {
                file,
                source,
                unreported,
            } => std::iter::once(ProcessEvent::TraceNotCut { file, source })
                .chain(
                    unreported
                        .map(|unreported| ProcessEvent::TraceLossUnreported { file, unreported }),
                )
                .collect(),
            TraceStop::NotReported { file, unreported } => {
                vec![ProcessEvent::TraceLossUnreported { file, unreported }]
            }
        };
        for event in unfinished {
            standard_error(event.into());
        }
    }
}

/// The debug trace of this process under `--debug`, its run id from the secure random source and its files written through the given effects within the given bounds; none under `--no-debug`.
fn start_trace(
    tracing: Tracing,
    environment: &impl Fn(Variable) -> Option<OsString>,
    filesystem: OperatingSystemFilesystem,
    trace_effects: &TraceEffects,
    trace_bounds: TraceBounds,
) -> Result<Option<Arc<Trace>>, CommandLineFailure> {
    match tracing {
        Tracing::NoDebug => Ok(None),
        Tracing::Debug => {
            let directory = TraceDirectory::resolve(environment)
                .map_err(|failure| CommandLineFailure::Directories(failure.into()))?;
            let mut run_id = [0; RUN_ID_BYTES];
            fill_with_secure_random_bytes(&mut run_id);
            Trace::start(
                &directory,
                &|path| filesystem.create_private_directory(path),
                RunId::from_random_bytes(run_id),
                trace_effects,
                trace_bounds,
            )
            .map(|trace| Some(Arc::new(trace)))
            .map_err(CommandLineFailure::Trace)
        }
    }
}

/// Sets the panic hook that records each panic's source location, never its message, flushes and drains the trace and reports each stop that left it unfinished on standard error, then goes on to the hook it replaced.
fn record_panic_locations(trace: Arc<Trace>, standard_error: RunRecord) {
    let replaced = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        if let Some(location) = panic.location() {
            trace.record(&ProcessEvent::Panicked(PanicLocation::of(location)).into());
        }
        report_unfinished_trace_stops(trace.flush(), trace.drain(), &standard_error);
        replaced(panic);
    }));
}

/// The salt of this process's events file, drawn once from the secure random source.
fn location_salt_drawn_now() -> LocationSalt {
    let mut salt = [0; LOCATION_SALT_BYTES];
    fill_with_secure_random_bytes(&mut salt);
    LocationSalt::from_random_bytes(salt)
}

/// The trace's clocks started now: milliseconds since this call, and the latest wall-clock reading at or after the Unix epoch.
fn trace_clocks_started_now() -> TraceClocks {
    let started = std::time::Instant::now();
    let last_wall_reading = AtomicU64::new(0);
    TraceClocks {
        monotonic_ms: Arc::new(move || saturating_milliseconds(started.elapsed())),
        wall_ms: Arc::new(move || {
            wall_clock_reading(SystemTime::now(), &last_wall_reading, &|_event| {})
        }),
    }
}

thread_local! {
    /// The standard error whose run record line this thread writes under that standard error's lock, if any.
    static STANDARD_ERROR_WRITTEN_ON_THIS_THREAD: Cell<Option<NonNull<()>>> = const { Cell::new(None) };
}

/// This thread named as the one writing a run record line to one standard error until the guard drops, so a panic hook the write sets off on this thread never waits on that standard error's lock.
struct WritingStandardError {
    written_before: Option<NonNull<()>>,
}

impl WritingStandardError {
    /// Names this thread as the one writing a run record line to `written`.
    fn of(written: NonNull<()>) -> Self {
        Self {
            written_before: STANDARD_ERROR_WRITTEN_ON_THIS_THREAD.replace(Some(written)),
        }
    }
}

impl Drop for WritingStandardError {
    fn drop(&mut self) {
        STANDARD_ERROR_WRITTEN_ON_THIS_THREAD.set(self.written_before);
    }
}

/// The run record written to the standard error stream and, when there is one, into the trace, leaving a line out when this thread already writes to that standard error, as a panic hook on the thread whose write panicked.
fn run_record_on<StandardError: Write + Send + 'static>(
    stderr: &Arc<Mutex<StandardError>>,
    trace: Option<Arc<Trace>>,
) -> RunRecord {
    let stderr = Arc::clone(stderr);
    Arc::new(move |event: Event| {
        let written = NonNull::from(&*stderr).cast::<()>();
        if STANDARD_ERROR_WRITTEN_ON_THIS_THREAD.get() != Some(written) {
            let _writing = WritingStandardError::of(written);
            drop(write_run_record(
                &mut *stderr.lock().unwrap_or_else(PoisonError::into_inner),
                &event,
            ));
        }
        if let Some(trace) = &trace {
            trace.record(&event);
        }
    })
}

/// Binds the endpoint under the key where the placement says, with the relays, going out to them the process's way, and with no way out on loopback alone, its gate closings and its transport recorded to the process's run record under its salt, then names it in the process's trace when there is one.
fn recorded_endpoint(
    key: SecretKey,
    gate_key: GateKey,
    relays: impl IntoIterator<Item = RelayUrl> + Send + 'static,
    monotonic: MonotonicClock,
    placement: EndpointPlacement,
    process: &ProcessRecord,
) -> Pin<Box<dyn Future<Output = Result<NodeEndpoint, EndpointNotBound>> + Send>> {
    let way_out = match &placement {
        EndpointPlacement::OnEveryAddress(_) => WayOut {
            relays: relays.into_iter().collect(),
            way_to_relays: Arc::clone(&process.way_to_relays),
        },
        EndpointPlacement::OnLoopbackAlone => WayOut::default(),
    };
    Box::pin(bound_in_trace(
        NodeEndpoint::bind(
            key,
            gate_key,
            way_out,
            fill_with_secure_random_bytes,
            gate_closing_recorder(Arc::clone(&process.record)),
            HeldConnections::new(
                monotonic,
                TransportRecord::new(Arc::clone(&process.record), process.salt),
            ),
            placement,
        ),
        process.trace.clone(),
    ))
}

/// Binds the endpoint, then names it in the trace when there is one.
async fn bound_in_trace(
    binding: impl Future<Output = Result<NodeEndpoint, EndpointNotBound>>,
    trace: Option<Arc<Trace>>,
) -> Result<NodeEndpoint, EndpointNotBound> {
    let endpoint = binding.await?;
    if let Some(trace) = trace {
        trace.note_endpoint(endpoint.endpoint().id());
    }
    Ok(endpoint)
}

/// Says how the process ends after a command: the status it reached, or the failure's own after recording the failure's message.
fn exit_status_after(
    outcome: Result<ExitStatus, CommandLineFailure>,
    record: &dyn Fn(Event),
) -> ExitStatus {
    outcome.unwrap_or_else(|failure| {
        let status = failure.exit_status();
        record(ProcessEvent::CommandFailed(Box::new(failure)).into());
        status
    })
}

/// The network a command is to serve by what it was told, settled on this process's filesystem and run record.
fn settled_network(
    asked: NetworkAsked,
    directories: &Directories,
    filesystem: OperatingSystemFilesystem,
    process: &ProcessRecord,
) -> Result<SettledNetwork, CommandLineFailure> {
    network::network_to_serve(asked, directories, &filesystem, process.record.as_ref())
        .map_err(CommandLineFailure::NetworkToServe)
}

/// The network settled, made where it is new from this process's random source.
fn network_made_where_new(
    settled: SettledNetwork,
    directories: &Directories,
    filesystem: OperatingSystemFilesystem,
    process: &ProcessRecord,
) -> Result<NetworkToServe, CommandLineFailure> {
    settled
        .made_where_new(
            directories,
            &filesystem,
            fill_with_secure_random_bytes,
            process.record.as_ref(),
        )
        .map_err(CommandLineFailure::NetworkToServe)
}

/// Serves the MCP tools of the network the command was told of, until the session ends, its endpoint bound where the flags and the network's hosts say, building every side effect the server runs on.
fn serve_mcp(
    asked: NetworkAsked,
    placement: PlacementArgs,
    member: MemberArgs,
    handed_key: Option<HandedKey>,
    directories: Directories,
    process: &ProcessRecord,
    filesystem: OperatingSystemFilesystem,
) -> Result<ExitStatus, CommandLineFailure> {
    let settled = settled_network(asked, &directories, filesystem, process)?;
    if let SettledNetwork::New(network) = &settled {
        placement
            .refuse_without_a_network(network)
            .map_err(CommandLineFailure::FlagsWithoutAHost)?;
    }
    let served = network_made_where_new(settled, &directories, filesystem, process)?;
    let start = session_start(&served, member, handed_key, &directories, filesystem)?;
    let doctor = DoctorCommand::of(served.network(), &directories);
    let placement = placement
        .placement_in(served.network(), &start.network.config)
        .map_err(CommandLineFailure::FlagsWithoutAHost)?;
    ensure_clock_after_unix_epoch()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(CommandLineFailure::Runtime)?;
    let process_id = std::process::id();
    let process = process.clone();
    let exit = runtime.block_on(async move {
        let inbox = InboxSocket::start(
            &directories,
            process_id,
            &OperatingSystemProcessTable,
            Arc::new(RuntimeClock),
            inbox_recorder(Arc::clone(&process.record)),
        )
        .map_err(CommandLineFailure::InboxSocket)?;
        let arrivals = Arrivals {
            inbox: Arc::new(inbox),
            received_files: ReceivedFiles::in_runtime_directory(directories.clone(), filesystem),
        };
        let key_locks = KeyLocks::in_runtime_directory(directories, wall_clock_of(&process))
            .once_tried()
            .map_err(CommandLineFailure::KeyLockNotMade)?;
        let signals = forward_shutdown_signals()?;
        let effects = server_effects(
            arrivals,
            key_locks,
            process,
            placement,
            &start.keys,
            doctor,
            filesystem,
        )?;
        Ok(mcp::serve(
            tokio::io::stdin(),
            tokio::io::stdout(),
            signals,
            start,
            effects,
        )
        .await)
    })?;
    runtime.shutdown_background();
    Ok(exit_status_of(exit))
}

/// What a session of the network starts from, refusing a network whose keys no node takes: the key it was handed, or else the card files of this machine, the network from its file or the invitation, and the name and the card given.
fn session_start(
    served: &NetworkToServe,
    member: MemberArgs,
    handed_key: Option<HandedKey>,
    directories: &Directories,
    filesystem: OperatingSystemFilesystem,
) -> Result<SessionStart, CommandLineFailure> {
    let network = served
        .session_network(directories, &filesystem)
        .map_err(CommandLineFailure::NetworkConfig)?;
    let SessionNetwork { config, keeping } = &network;
    Network::new(config.clone(), keeping.clone()).map_err(CommandLineFailure::NetworkRefused)?;
    Ok(SessionStart {
        keys: handed_key.map_or_else(
            || {
                SessionKeys::CardFiles(CardFiles::new(
                    directories.clone(),
                    served.network().clone(),
                    filesystem,
                    Arc::new(|seed: &mut [u8; RANDOM_BYTES_PER_SECRET_KEY]| {
                        fill_with_secure_random_bytes(seed);
                    }),
                ))
            },
            SessionKeys::Handed,
        ),
        network,
        name: member.name,
        card: member.card,
    })
}

/// Forwards SIGTERM, SIGINT and SIGHUP, as they arrive, to the session.
fn forward_shutdown_signals() -> Result<mpsc::UnboundedReceiver<ShutdownSignal>, CommandLineFailure>
{
    let mut terminate = listen_for(SignalKind::terminate(), TERMINATE_SIGNAL)?;
    let mut interrupt = listen_for(SignalKind::interrupt(), INTERRUPT_SIGNAL)?;
    let mut hangup = listen_for(SignalKind::hangup(), HANGUP_SIGNAL)?;
    let (signals, received) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        loop {
            let arrived = tokio::select! {
                Some(()) = terminate.recv() => ShutdownSignal::Terminate,
                Some(()) = interrupt.recv() => ShutdownSignal::Interrupt,
                Some(()) = hangup.recv() => ShutdownSignal::Hangup,
                else => return,
            };
            if signals.send(arrived).is_err() {
                return;
            }
        }
    });
    Ok(received)
}

/// The check of a relay as this process's member reaches it, under a fresh key and with a fresh name resolver each time.
fn relay_check_of(process: &ProcessRecord) -> Result<RelayCheck, CommandLineFailure> {
    relay_check_as_a_member(
        process.way_to_relays.authorities(),
        DnsResolver::new,
        SecretKey::generate,
    )
    .map_err(CommandLineFailure::RelayTrust)
}

/// Where what other members send is put: their messages, and their files.
struct Arrivals {
    inbox: Arc<InboxSocket>,
    received_files: ReceivedFiles,
}

/// The side effects of the MCP server and its node: the clocks, a secure random source, where what arrives is put, the question asked of relays, the locks of the keys, the endpoint binding where the placement says and recording its transport to the process, the run record, the command that checks the network, and the reading of every kept member's key where the session's own is kept beside them and the placement calls for it.
fn server_effects(
    arrivals: Arrivals,
    key_locks: KeyLocks,
    process: ProcessRecord,
    placement: EndpointPlacement,
    keys: &SessionKeys,
    doctor: DoctorCommand,
    network_files: OperatingSystemFilesystem,
) -> Result<ServerEffects, CommandLineFailure> {
    Ok(ServerEffects {
        node: NodeEffects {
            clock: wall_clock_of(&process),
            monotonic: Arc::new(RuntimeClock),
            fill_probe_nonce: Arc::new(|nonce: &mut Nonce| fill_with_secure_random_bytes(nonce)),
            report: Arc::clone(&process.record),
            inbox: arrivals.inbox,
            received_files: arrivals.received_files,
            probe_relay: relay_check_of(&process)?,
            read_registry_keys: match keys {
                SessionKeys::CardFiles(files) => {
                    let files = files.clone();
                    registry_reader_at(&placement, Arc::new(move || files.keys_of_every_member()))
                }
                SessionKeys::Handed(_) => None,
            },
            doctor,
            network_files,
        },
        bind_endpoint: Arc::new(move |card_key, gate_key, relays, monotonic| {
            recorded_endpoint(
                card_key,
                gate_key,
                relays,
                monotonic,
                placement.clone(),
                &process,
            )
        }),
        key_locks,
        time_zone: Arc::new(jiff::tz::TimeZone::system),
    })
}

/// The wall clock of the process, whose reading before the epoch goes to its run record.
fn wall_clock_of(process: &ProcessRecord) -> Clock {
    Arc::new(recording_wall_clock(Arc::clone(&process.record)))
}

/// The wall clock handed to a node: milliseconds since the Unix epoch, holding its last reading when the machine's clock is set back before the epoch.
fn recording_wall_clock(record: RunRecord) -> impl Fn() -> u64 + Send + Sync + 'static {
    let last_reading = AtomicU64::new(0);
    move || wall_clock_reading(SystemTime::now(), &last_reading, record.as_ref())
}

/// The milliseconds since the Unix epoch at `now`, remembered as the last reading; a `now` before the epoch is recorded and answered by the last reading.
fn wall_clock_reading(now: SystemTime, last_reading: &AtomicU64, record: &dyn Fn(Event)) -> u64 {
    match unix_milliseconds_of(now) {
        Ok(milliseconds) => {
            last_reading.store(milliseconds, Ordering::Relaxed);
            milliseconds
        }
        Err(_before_epoch) => {
            record(ProcessEvent::ClockBeforeUnixEpoch.into());
            last_reading.load(Ordering::Relaxed)
        }
    }
}

/// Refuses a machine clock reading a time before the Unix epoch.
fn ensure_clock_after_unix_epoch() -> Result<(), CommandLineFailure> {
    unix_milliseconds_of(SystemTime::now()).map(|_milliseconds| ())
}

/// Fills the bytes from the operating system's secure random source, by way of fresh secret keys.
fn fill_with_secure_random_bytes<const LENGTH: usize>(bytes: &mut [u8; LENGTH]) {
    for chunk in bytes.chunks_mut(RANDOM_BYTES_PER_SECRET_KEY) {
        for (byte, random) in chunk.iter_mut().zip(SecretKey::generate().to_bytes()) {
            *byte = random;
        }
    }
}

/// Hands the reason a gossip connection was closed at the network secret gate to the run record.
fn gate_closing_recorder(record: RunRecord) -> impl Fn(GateFailure) + Send + Sync + 'static {
    move |failure| record(TransportEvent::GateClosed(failure).into())
}

/// Hands what the inbox socket records to the run record.
fn inbox_recorder(record: RunRecord) -> impl Fn(InboxEvent) + Send + Sync + 'static {
    move |event| record(event.into())
}

/// The run record written to standard error alone.
fn standard_error_record() -> RunRecord {
    run_record_on(&Arc::new(Mutex::new(io::stderr())), None)
}

/// The process exit of a session: success once it stopped, failure when a second signal ended it at once.
const fn exit_status_of(exit: Exit) -> ExitStatus {
    match exit {
        Exit::Stopped => ExitStatus::Success,
        Exit::AtOnce => ExitStatus::Failure,
    }
}

/// Runs a network command against the directories the environment names.
fn run_network_command(
    command: &NetworkCommand,
    environment: impl Fn(Variable) -> Option<OsString>,
    filesystem: OperatingSystemFilesystem,
    result: &mut impl Write,
    record: &mut impl Write,
) -> Result<(), CommandLineFailure> {
    let handed = HandedValues {
        owner_key: handed_text(&environment, handed::OWNER_KEY_VARIABLE),
        invitation: HandedInvitation::in_environment(&environment),
    };
    let directories =
        Directories::establish(environment, &filesystem, CardsDirectoryOverride::NotOffered)
            .map_err(CommandLineFailure::Directories)?;
    let now_unix_seconds = unix_seconds_of(SystemTime::now())?;
    network::run(
        command,
        &NetworkSources {
            directories: &directories,
            handed,
        },
        &filesystem,
        fill_with_secure_random_bytes,
        now_unix_seconds,
        result,
        record,
    )
    .map_err(CommandLineFailure::Network)
}

/// What an observer or doctor command runs on: its directories, runtime and effects.
struct ObserverRuntime {
    directories: Arc<Directories>,
    runtime: tokio::runtime::Runtime,
    effects: ObserverEffects,
    operator_effects: OperatorEffects,
}

/// Builds the single-threaded runtime and the effects an observer or doctor command runs on.
fn observer_runtime(
    directories: Directories,
    process: &ProcessRecord,
    filesystem: OperatingSystemFilesystem,
    interruption: Interruption,
) -> Result<ObserverRuntime, CommandLineFailure> {
    let directories = Arc::new(directories);
    let started_at_milliseconds = unix_milliseconds_of(SystemTime::now())?;
    let started = Instant::now();
    let clock = move || {
        let elapsed = saturating_milliseconds(started.elapsed());
        started_at_milliseconds.saturating_add(elapsed)
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(CommandLineFailure::Runtime)?;
    let interrupted = {
        let _inside_runtime = runtime.enter();
        interrupt_for(interruption)?
    };
    let (effects, operator_effects) = observer_effects(
        Arc::clone(&directories),
        clock,
        interrupted,
        process,
        filesystem,
    )?;
    Ok(ObserverRuntime {
        directories,
        runtime,
        effects,
        operator_effects,
    })
}

/// Runs an observer command to its end on its own runtime, handing it the invitation of the environment.
fn run_observer_command(
    command: &ObserverCommand,
    handed: Option<HandedInvitation>,
    directories: Directories,
    process: &ProcessRecord,
    filesystem: OperatingSystemFilesystem,
    result: &mut (impl Write + Send),
) -> Result<(), CommandLineFailure> {
    let ObserverRuntime {
        directories,
        runtime,
        effects,
        operator_effects,
    } = observer_runtime(directories, process, filesystem, command.interruption())?;
    runtime
        .block_on(observer::run(
            command,
            &directories,
            &filesystem,
            handed,
            effects,
            operator_effects,
            result,
        ))
        .map_err(CommandLineFailure::Observer)
}

/// Runs the doctor on its own runtime, on the network the command was told of and the keys a session here gets, and returns its exit status.
fn run_doctor_command(
    asked: NetworkAsked,
    keys: KeysOfASession,
    directories: Directories,
    process: &ProcessRecord,
    filesystem: OperatingSystemFilesystem,
    result: &mut impl Write,
) -> Result<ExitStatus, CommandLineFailure> {
    let network =
        doctor::network_to_check(asked, &directories, &filesystem, process.record.as_ref())
            .map_err(CommandLineFailure::NetworkToServe)?;
    let ObserverRuntime {
        directories,
        runtime,
        effects,
        operator_effects: _,
    } = observer_runtime(directories, process, filesystem, doctor::INTERRUPTION)?;
    let check_relay = relay_check_of(process)?;
    runtime
        .block_on(doctor::run(
            &SessionToCheck { network, keys },
            &directories,
            &filesystem,
            effects,
            &process.way_to_relays,
            check_relay,
            result,
        ))
        .map_err(CommandLineFailure::Doctor)
}

/// Builds the effects of an observer or doctor command from the process's record, trace and salt.
fn observer_effects(
    directories: Arc<Directories>,
    clock: impl Fn() -> u64 + Send + Sync + 'static,
    interrupted: Pin<Box<dyn Future<Output = ()> + Send>>,
    process: &ProcessRecord,
    filesystem: OperatingSystemFilesystem,
) -> Result<(ObserverEffects, OperatorEffects), CommandLineFailure> {
    let probe_relay = relay_check_of(process)?;
    let record = Arc::clone(&process.record);
    let accept_record = Arc::clone(&record);
    let process = process.clone();
    let clock: Clock = Arc::new(clock);
    let effects = ObserverEffects {
        network_files: filesystem,
        clock: Arc::clone(&clock),
        monotonic: Arc::new(RuntimeClock),
        fill_seed: Arc::new(|seed: &mut [u8; RANDOM_BYTES_PER_SECRET_KEY]| {
            fill_with_secure_random_bytes(seed);
        }),
        bind_endpoint: Box::new(move |key, gate_key, relays, monotonic, placement| {
            recorded_endpoint(key, gate_key, relays, monotonic, placement, &process)
        }),
        read_registry_keys: {
            let directories = Arc::clone(&directories);
            Arc::new(move |network| registry_keys(&directories, network, &filesystem))
        },
        report: record,
        interrupted,
    };
    let operator_effects = OperatorEffects {
        key_locks: KeyLocks::in_runtime_directory(Directories::clone(&directories), clock),
        fill_probe_nonce: Arc::new(|nonce: &mut Nonce| fill_with_secure_random_bytes(nonce)),
        probe_relay,
        start_inbox: Box::new(move || {
            InboxSocket::start(
                &directories,
                std::process::id(),
                &OperatingSystemProcessTable,
                Arc::new(RuntimeClock),
                inbox_recorder(accept_record),
            )
            .map(Arc::new)
        }),
    };
    Ok((effects, operator_effects))
}

/// Whole milliseconds of the duration, holding at `u64::MAX` for one longer than a `u64` of milliseconds holds.
fn saturating_milliseconds(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// Milliseconds since the Unix epoch at the instant, refusing an instant before it.
fn unix_milliseconds_of(instant: SystemTime) -> Result<u64, CommandLineFailure> {
    instant
        .duration_since(UNIX_EPOCH)
        .map(saturating_milliseconds)
        .map_err(|_before_epoch| CommandLineFailure::ClockBeforeUnixEpoch)
}

/// Whole seconds since the Unix epoch at the instant, refusing an instant before it.
fn unix_seconds_of(instant: SystemTime) -> Result<u64, CommandLineFailure> {
    unix_milliseconds_of(instant).map(|milliseconds| milliseconds / MILLISECONDS_PER_SECOND)
}

/// Runs the infrastructure command on a runtime of its own, its run record on `stderr` and its trace on the given setup, and says how the process ends.
#[cfg(feature = "relay")]
fn run_infrastructure_command(
    command: InfrastructureCommand,
    environment: impl Fn(Variable) -> Option<OsString>,
    result: &mut (impl Write + Send),
    stderr: impl Write + Send + 'static,
    setup: ProcessSetup<'_>,
) -> ExitStatus {
    let filesystem = setup.filesystem;
    run_traced(
        TracedCommand::RunningAHost(infra::RUN_INFRASTRUCTURE_COMMAND),
        command.debug().tracing(),
        environment,
        CardsDirectoryOverride::NotOffered,
        stderr,
        setup,
        |directories, process| {
            serve_infrastructure(command, &directories, process, filesystem, result)
                .map(|()| ExitStatus::Success)
        },
    )
}

/// Takes the setup line from the environment, writes the host's files where none stand, and serves the host as `run-infrastructure` does.
#[cfg(feature = "relay")]
fn run_prepared_host_command(
    command: &PreparedHostCommand,
    environment: impl Fn(Variable) -> Option<OsString>,
    result: &mut (impl Write + Send),
    stderr: impl Write + Send + 'static,
    setup: ProcessSetup<'_>,
) -> ExitStatus {
    let PreparedHostCommand::RunPreparedHost {
        bind_address,
        behind_proxy,
        debug,
    } = command;
    let handed = handed_text(&environment, host_setup::HOST_SETUP_VARIABLE);
    let prepared = match host_setup::prepared_host_in(handed.as_deref()) {
        Ok(prepared) => prepared,
        Err(refusal) => {
            run_record_on(&Arc::new(Mutex::new(stderr)), None)(
                ProcessEvent::CommandFailed(Box::new(refusal)).into(),
            );
            return ExitStatus::UsageError;
        }
    };
    let filesystem = setup.filesystem;
    run_traced(
        TracedCommand::RunningAHost(host_setup::RUN_PREPARED_HOST_COMMAND),
        debug.tracing(),
        environment,
        CardsDirectoryOverride::NotOffered,
        stderr,
        setup,
        |directories, process| {
            host_setup::write_host_files(
                &prepared,
                &directories,
                &filesystem,
                unix_seconds_of(SystemTime::now())?,
                &process.record,
            )
            .map_err(CommandLineFailure::Network)?;
            serve_infrastructure(
                prepared.into_infrastructure_command(*bind_address, *behind_proxy, *debug),
                &directories,
                process,
                filesystem,
                result,
            )
            .map(|()| ExitStatus::Success)
        },
    )
}

/// Refuses a clock before the Unix epoch and serves the host until a stop signal.
#[cfg(feature = "relay")]
fn serve_infrastructure(
    command: InfrastructureCommand,
    directories: &Directories,
    process: &ProcessRecord,
    filesystem: OperatingSystemFilesystem,
    result: &mut (impl Write + Send),
) -> Result<(), CommandLineFailure> {
    ensure_clock_after_unix_epoch()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(CommandLineFailure::Runtime)?;
    let stopped = {
        let _inside_runtime = runtime.enter();
        stop_requested()?
    };
    runtime
        .block_on(infra::run(
            command,
            directories,
            &filesystem,
            infrastructure_effects(stopped, process)?,
            result,
        ))
        .map_err(CommandLineFailure::Infrastructure)
}

/// The side effects of the infrastructure command: the secure random source, the wall clock, the gated endpoint, the embedded relay, the stop signals and the run record on stderr.
#[cfg(feature = "relay")]
fn infrastructure_effects(
    stopped: StopRequested,
    process: &ProcessRecord,
) -> Result<InfrastructureEffects, CommandLineFailure> {
    let record = Arc::clone(&process.record);
    let check_relay = relay_check_of(process)?;
    let process = process.clone();
    Ok(InfrastructureEffects {
        fill_from_secure_source: Box::new(|seed: &mut [u8; RANDOM_BYTES_PER_SECRET_KEY]| {
            fill_with_secure_random_bytes(seed);
        }),
        clock: Arc::new(recording_wall_clock(Arc::clone(&record))),
        bind_endpoint: Box::new(move |key, gate_key, relay, monotonic| {
            recorded_endpoint(
                key,
                gate_key,
                [relay],
                monotonic,
                EndpointPlacement::default(),
                &process,
            )
        }),
        monotonic: Arc::new(RuntimeClock),
        check_relay,
        start_relay: Box::new(|site| Box::pin(infra::start_embedded_relay(site))),
        stopped,
        report: record,
    })
}

/// The interrupt a command waits for: SIGINT heard from now on, or never, leaving SIGINT its default.
fn interrupt_for(
    interruption: Interruption,
) -> Result<Pin<Box<dyn Future<Output = ()> + Send>>, CommandLineFailure> {
    match interruption {
        Interruption::EndsTheCommand => interrupt_requested(SignalKind::interrupt()),
        Interruption::EndsTheProcess => Ok(Box::pin(std::future::pending())),
    }
}

/// Listens for the interrupt signal now, refusing to start when it cannot be heard, and resolves when it arrives.
fn interrupt_requested(
    kind: SignalKind,
) -> Result<Pin<Box<dyn Future<Output = ()> + Send>>, CommandLineFailure> {
    let mut interrupt = listen_for(kind, INTERRUPT_SIGNAL)?;
    Ok(Box::pin(async move {
        interrupt.recv().await;
    }))
}

/// Listens for the interrupt and terminate signals now, refusing to start when either cannot be heard, and resolves at the first of them.
#[cfg(feature = "relay")]
fn stop_requested() -> Result<StopRequested, CommandLineFailure> {
    let mut interrupt = listen_for(SignalKind::interrupt(), INTERRUPT_SIGNAL)?;
    let mut terminate = listen_for(SignalKind::terminate(), TERMINATE_SIGNAL)?;
    Ok(Box::pin(async move {
        tokio::select! {
            _interrupted = interrupt.recv() => {}
            _terminated = terminate.recv() => {}
        }
    }))
}

/// The stream of one signal, refusing a signal this process cannot listen for.
fn listen_for(kind: SignalKind, name: &'static str) -> Result<Signal, CommandLineFailure> {
    signal(kind).map_err(|source| CommandLineFailure::SignalNotHeard {
        signal: name,
        source,
    })
}

#[cfg(test)]
#[path = "../tests/common/fresh_directory.rs"]
mod fresh_directory;

#[cfg(test)]
#[path = "../tests/common/remove_scratch.rs"]
mod remove_scratch;

#[cfg(test)]
#[path = "../tests/common/this_process_directory.rs"]
mod this_process_directory;

#[cfg(test)]
#[path = "scratch_environment.rs"]
mod scratch_environment;

#[cfg(test)]
#[path = "scratch_removal.rs"]
mod scratch_removal;

#[cfg(test)]
#[path = "secret_leak_forms.rs"]
mod secret_leak_forms;

#[cfg(test)]
#[path = "seeded_draws.rs"]
mod seeded_draws;

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::ffi::OsStr;
    use std::num::NonZeroU64;
    use std::path::Path;
    use std::time::Duration;

    use std::sync::atomic::AtomicBool;

    use clap::CommandFactory;
    use clap::error::ErrorKind;
    use estafette::crypto::KEY_LEN;
    use estafette::dirs::{TraceFileKind, trace_file_of};
    use estafette::trace::{CreateTraceFile, SpawnThread, TraceFile};

    use super::*;
    use crate::secret_leak_forms::{SECRET_DEBUG_CASES, text_forms_of};
    use crate::seeded_draws::Draws;

    const SECONDS_AFTER_EPOCH: u64 = 1_700_000_000;
    const MILLISECONDS_AFTER_EPOCH: u64 = 1_700_000_000_123;
    const SPEC_PROGRAM_PURPOSE: &str = "estafette lets AI agents send each other text messages and files, from one session to another";
    /// Sends no iroh line anywhere: one test process runs many traced commands, and a process holds one global subscriber.
    const IROH_LINES_LEFT_OUT: InstallIrohLines = |_trace| Ok(());
    /// Sets no panic hook: one test process runs many traced commands, and a process holds one panic hook.
    const PANICS_LEFT_UNRECORDED: RecordPanics = |_trace, _standard_error| {};
    /// The command name the traced commands of these tests run under.
    const TRACED_COMMAND: TracedCommand = TracedCommand::Serving(ServingCommand::Mcp);

    /// A scratch directory tree that is removed when this value is dropped, whether the test passed or failed.
    struct ScratchRoot(PathBuf);

    impl Drop for ScratchRoot {
        fn drop(&mut self) {
            crate::scratch_removal::remove_when_the_test_ends(&self.0);
        }
    }

    /// The filesystem as the user of this test process uses it.
    fn filesystem_of_this_process() -> OperatingSystemFilesystem {
        OperatingSystemFilesystem::of_this_process().unwrap()
    }

    /// A scratch root for the test, removed when the guard drops, and the environment naming its three base directories.
    fn scratch_environment(prefix: &str) -> (ScratchRoot, impl Fn(Variable) -> Option<OsString>) {
        let root = crate::this_process_directory::fresh_directory_of_this_process_in(
            &std::env::temp_dir(),
            prefix,
        )
        .unwrap();
        let environment = crate::scratch_environment::scratch_environment(&root);
        (ScratchRoot(root), environment)
    }

    #[test]
    fn spec_3_13_the_program_help_opens_with_what_estafette_does_whatever_subcommands_it_flattens()
    {
        let help = EstafetteArguments::command().render_help().to_string();

        assert_eq!(help.lines().next(), Some(SPEC_PROGRAM_PURPOSE));
    }

    const ENDPOINT_COMMANDS: &[&str] = &[
        "show-peers",
        "tail",
        "test-send",
        "mcp",
        "doctor",
        #[cfg(feature = "relay")]
        "run-infrastructure",
        #[cfg(feature = "relay")]
        "run-prepared-host",
    ];
    const COMMANDS_WITHOUT_AN_ENDPOINT: [&str; 4] =
        ["create-card", "make-key", "list-cards", "network"];
    const DEBUG_FLAG: &str = "debug";
    const NO_DEBUG_FLAG: &str = "no-debug";
    const SPEC_TRACE_HELP_STATEMENTS: [&str; 11] = [
        "traces/ under the data directory",
        "<start>-<run>-estafette.events.jsonl",
        "which is the file safe to post",
        "<start>-<run>-estafette.raw.jsonl",
        "which is not safe to post",
        "the default until v1.0.0",
        "rolls over once at 64 MiB into a .1 file that replaces any earlier one",
        "at most 128 MiB per file",
        "at most 1 GiB",
        "written in the last 10 minutes",
        "Write no debug trace for this run: create no trace file and start no trace writer",
    ];

    /// The long flags the command takes, without the leading dashes.
    fn long_flags_of(command: &clap::Command) -> Vec<String> {
        command
            .get_arguments()
            .filter_map(clap::Arg::get_long)
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn observability_decision_1_the_debug_pair_is_on_every_command_that_starts_an_endpoint_and_on_no_other()
     {
        let program = EstafetteArguments::command();
        let listed: BTreeSet<&str> = ENDPOINT_COMMANDS
            .iter()
            .copied()
            .chain(COMMANDS_WITHOUT_AN_ENDPOINT)
            .collect();
        let defined: BTreeSet<&str> = program
            .get_subcommands()
            .map(clap::Command::get_name)
            .collect();
        assert_eq!(defined, listed);

        for name in ENDPOINT_COMMANDS {
            let flags = long_flags_of(program.find_subcommand(name).unwrap());
            assert!(
                flags.iter().any(|flag| flag == DEBUG_FLAG),
                "{name}: {flags:?}"
            );
            assert!(
                flags.iter().any(|flag| flag == NO_DEBUG_FLAG),
                "{name}: {flags:?}"
            );
        }
        for name in COMMANDS_WITHOUT_AN_ENDPOINT {
            let command = program.find_subcommand(name).unwrap();
            for command in std::iter::once(command).chain(command.get_subcommands()) {
                let flags = long_flags_of(command);
                assert!(
                    !flags.iter().any(|flag| flag == DEBUG_FLAG),
                    "{name}: {flags:?}"
                );
                assert!(
                    !flags.iter().any(|flag| flag == NO_DEBUG_FLAG),
                    "{name}: {flags:?}"
                );
            }
        }
    }

    #[test]
    fn observability_decision_1_the_last_of_debug_and_no_debug_wins_and_debug_is_the_default() {
        let cases: [(&[&str], Tracing); 4] = [
            (&[], Tracing::Debug),
            (&["--no-debug"], Tracing::NoDebug),
            (&["--debug", "--no-debug"], Tracing::NoDebug),
            (&["--no-debug", "--debug"], Tracing::Debug),
        ];
        for (flags, expected) in cases {
            let arguments = ["estafette", "mcp", "lab"].iter().chain(flags.iter());
            let Command::Mcp { debug, .. } = EstafetteArguments::try_parse_from(arguments)
                .unwrap()
                .command
            else {
                panic!("mcp parses as the mcp command");
            };

            assert_eq!(debug.tracing(), expected, "{flags:?}");
        }
    }

    #[test]
    fn observability_decision_3_each_endpoint_command_help_states_what_the_trace_writes_where_which_file_is_safe_to_post_and_its_four_bounds()
     {
        let mut program = EstafetteArguments::command();
        program.build();

        for name in ENDPOINT_COMMANDS {
            let help = program
                .find_subcommand_mut(name)
                .unwrap()
                .render_long_help()
                .to_string();
            for statement in SPEC_TRACE_HELP_STATEMENTS {
                assert!(
                    help.contains(statement),
                    "{name} help lacks {statement:?}:\n{help}"
                );
            }
        }
    }

    #[test]
    fn spec_3_13_a_clock_after_the_unix_epoch_gives_its_seconds() {
        let instant = UNIX_EPOCH + Duration::from_secs(SECONDS_AFTER_EPOCH);

        assert_eq!(unix_seconds_of(instant).unwrap(), SECONDS_AFTER_EPOCH);
    }

    #[test]
    fn spec_3_13_a_clock_before_the_unix_epoch_is_refused_not_read_as_zero() {
        let instant = UNIX_EPOCH - Duration::from_secs(1);

        let refusal = unix_seconds_of(instant).unwrap_err();

        assert!(matches!(refusal, CommandLineFailure::ClockBeforeUnixEpoch));
        assert!(refusal.to_string().starts_with("the system clock reads"));
    }

    #[test]
    fn spec_3_1_a_clock_after_the_unix_epoch_gives_its_milliseconds_and_one_before_it_is_refused() {
        let after = UNIX_EPOCH + Duration::from_millis(MILLISECONDS_AFTER_EPOCH);
        let before = UNIX_EPOCH - Duration::from_millis(1);

        assert_eq!(
            unix_milliseconds_of(after).unwrap(),
            MILLISECONDS_AFTER_EPOCH
        );
        assert!(matches!(
            unix_milliseconds_of(before).unwrap_err(),
            CommandLineFailure::ClockBeforeUnixEpoch
        ));
    }

    const PROPERTY_CASES: u64 = 200;
    const MAXIMUM_STEPS: NonZeroU64 = NonZeroU64::new(20).unwrap();
    const MAXIMUM_HELD_BYTES: NonZeroU64 = NonZeroU64::new(40).unwrap();
    const MILLISECONDS_RANGE: NonZeroU64 = NonZeroU64::new(4_000_000_000_000).unwrap();
    const SIDES_OF_THE_EPOCH: NonZeroU64 = NonZeroU64::new(2).unwrap();

    fn held_bytes(draws: &mut Draws) -> Vec<u8> {
        (0..draws.below(MAXIMUM_HELD_BYTES))
            .map(|_byte| draws.byte())
            .collect()
    }

    #[test]
    fn spec_3_1_a_wall_clock_reading_is_the_latest_one_at_or_after_the_epoch_and_each_one_before_it_is_recorded()
     {
        for case in 0..PROPERTY_CASES {
            let last_reading = AtomicU64::new(0);
            let recorded = AtomicU64::new(0);
            let mut latest_valid_reading = 0;
            let mut before_epoch_readings = 0_u64;
            let mut draws = Draws::seeded(case);
            for step in 0..=draws.below(MAXIMUM_STEPS) {
                let milliseconds = draws.below(MILLISECONDS_RANGE);
                let at_or_after_epoch = draws.below(SIDES_OF_THE_EPOCH) == 0;
                let instant = if at_or_after_epoch {
                    UNIX_EPOCH + Duration::from_millis(milliseconds)
                } else {
                    UNIX_EPOCH - Duration::from_millis(milliseconds.saturating_add(1))
                };

                let reading = wall_clock_reading(instant, &last_reading, &|_event| {
                    recorded.fetch_add(1, Ordering::SeqCst);
                });

                if at_or_after_epoch {
                    latest_valid_reading = milliseconds;
                } else {
                    before_epoch_readings = before_epoch_readings.saturating_add(1);
                }
                assert_eq!(reading, latest_valid_reading, "case {case} step {step}");
                assert_eq!(
                    recorded.load(Ordering::SeqCst),
                    before_epoch_readings,
                    "case {case} step {step}"
                );
            }
        }
    }

    #[test]
    fn spec_3_13_a_command_ends_with_the_status_it_reached_or_failure_after_one_line_of_its_message()
     {
        for case in 0..PROPERTY_CASES {
            let outcome: Result<ExitStatus, CommandLineFailure> = match case % 4 {
                0 => Ok(ExitStatus::Success),
                1 => Ok(ExitStatus::Failure),
                2 => Ok(ExitStatus::DoctorFoundFailedCheck),
                _ => Err(CommandLineFailure::Runtime(io::Error::other(format!(
                    "failure of case {case}"
                )))),
            };
            let (expected_status, expected_line) = match &outcome {
                Ok(status) => (*status, String::new()),
                Err(failure) => (ExitStatus::Failure, format!("{failure}\n")),
            };
            let held = held_bytes(&mut Draws::seeded(case));
            let record = std::cell::RefCell::new(held.clone());

            let status = exit_status_after(outcome, &|event| {
                write_run_record(&mut *record.borrow_mut(), &event).unwrap();
            });

            let record = record.into_inner();
            let mut expected_record = held;
            expected_record.extend(expected_line.into_bytes());
            assert_eq!(status, expected_status, "case {case}");
            assert_eq!(record, expected_record, "case {case}");
        }
    }

    #[test]
    fn spec_3_13_standard_error_stays_writable_by_another_thread_while_a_command_runs() {
        const OTHER_THREAD_WRITES_WITHIN: Duration = Duration::from_millis(2000);
        const SCRATCH_PREFIX: &str = "estafette-stderr-writable";
        let (_scratch_removed_when_the_test_ends, scratch_variables) =
            scratch_environment(SCRATCH_PREFIX);
        let (written, other_thread_wrote) = std::sync::mpsc::channel();
        let first_lookup = AtomicBool::new(true);
        let wrote_in_time = AtomicBool::new(false);
        let environment = |variable: Variable| {
            if first_lookup.swap(false, Ordering::SeqCst) {
                let written = written.clone();
                std::thread::spawn(move || {
                    writeln!(io::stderr(), "another thread writes while the command runs").unwrap();
                    written.send(()).unwrap();
                });
                wrote_in_time.store(
                    other_thread_wrote
                        .recv_timeout(OTHER_THREAD_WRITES_WITHIN)
                        .is_ok(),
                    Ordering::SeqCst,
                );
            }
            scratch_variables(variable)
        };
        let Command::Observer(observer) =
            EstafetteArguments::try_parse_from(["estafette", "show-peers", "lab"])
                .unwrap()
                .command
        else {
            panic!("show-peers parses as an observer command");
        };

        let status = run_command(
            Command::Observer(observer),
            environment,
            ProcessSetup {
                filesystem: filesystem_of_this_process(),
                effects: &TraceEffects::of_the_operating_system(trace_clocks_started_now()),
                bounds: TraceBounds::SPEC,
                install_iroh_lines: IROH_LINES_LEFT_OUT,
                record_panics: PANICS_LEFT_UNRECORDED,
            },
        );

        assert_eq!(status, ExitStatus::Failure);
        assert!(
            wrote_in_time.load(Ordering::SeqCst),
            "another thread did not write to standard error within {OTHER_THREAD_WRITES_WITHIN:?} while the command ran"
        );
    }

    #[tokio::test]
    async fn spec_3_13_a_signal_that_cannot_be_heard_is_a_failure_naming_it_not_an_interrupt() {
        const UNLISTENABLE_SIGNAL_NUMBER: i32 = -1;

        let refusal = interrupt_requested(SignalKind::from_raw(UNLISTENABLE_SIGNAL_NUMBER))
            .err()
            .unwrap();

        assert!(matches!(
            refusal,
            CommandLineFailure::SignalNotHeard {
                signal: "SIGINT",
                ..
            }
        ));
        assert!(refusal.to_string().starts_with("cannot listen for SIGINT"));
    }

    #[test]
    fn spec_3_13_a_command_line_naming_a_malformed_invitation_or_host_line_is_refused_before_any_command_runs_with_status_2()
     {
        const MALFORMED: &str = "not-an-invitation";
        const USAGE_ERROR_EXIT_CODE: i32 = 2;
        for arguments in [
            &["estafette", "network", "join", MALFORMED][..],
            &["estafette", "network", "add-host", "lab", MALFORMED][..],
        ] {
            let refusal =
                EstafetteArguments::try_parse_from(arguments.iter().copied()).unwrap_err();

            assert_eq!(refusal.kind(), ErrorKind::ValueValidation, "{arguments:?}");
            assert_eq!(refusal.exit_code(), USAGE_ERROR_EXIT_CODE, "{arguments:?}");
        }
    }

    #[test]
    fn spec_3_9_a_session_that_stopped_exits_zero_and_one_ended_at_once_by_a_second_signal_exits_one()
     {
        let expected = [
            (Exit::Stopped, ExitStatus::Success),
            (Exit::AtOnce, ExitStatus::Failure),
        ];
        for (exit, status) in expected {
            assert_eq!(exit_status_of(exit), status, "{exit:?}");
        }
    }

    /// A trace file whose every write waits until the command's body has ended, appending to the bytes the test reads.
    struct HeldBackTraceFile {
        body_ended: Arc<Mutex<()>>,
        written: Arc<Mutex<Vec<u8>>>,
    }

    impl TraceFile for HeldBackTraceFile {
        fn set_length(&mut self, _length: u64) -> io::Result<()> {
            Ok(())
        }
    }

    impl Write for HeldBackTraceFile {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            drop(
                self.body_ended
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner),
            );
            self.written
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn observability_decision_12_every_event_a_command_records_is_in_the_trace_when_its_entry_function_returns()
     {
        const EVENTS_RECORDED: usize = 1000;
        const SPEC_CLOCK_EVENT_NAME: &str = "process.clock_before_unix_epoch";
        const SCRATCH_PREFIX: &str = "estafette-trace-drain";
        let (_scratch_removed_when_the_test_ends, environment) =
            scratch_environment(SCRATCH_PREFIX);
        let body_ended = Arc::new(Mutex::new(()));
        let written = Arc::new(Mutex::new(Vec::new()));
        let held_back_files = Arc::clone(&body_ended);
        let files_written = Arc::clone(&written);
        let trace_effects = TraceEffects {
            create_file: Arc::new(move |_path: &Path| -> io::Result<Box<dyn TraceFile>> {
                Ok(Box::new(HeldBackTraceFile {
                    body_ended: Arc::clone(&held_back_files),
                    written: Arc::clone(&files_written),
                }))
            }),
            ..TraceEffects::of_the_operating_system(trace_clocks_started_now())
        };
        let body_running = body_ended.lock().unwrap();

        let status = run_traced(
            TRACED_COMMAND,
            Tracing::Debug,
            environment,
            CardsDirectoryOverride::Offered(None),
            io::sink(),
            ProcessSetup {
                filesystem: filesystem_of_this_process(),
                effects: &trace_effects,
                bounds: TraceBounds::SPEC,
                install_iroh_lines: IROH_LINES_LEFT_OUT,
                record_panics: PANICS_LEFT_UNRECORDED,
            },
            move |_directories, process| {
                for _ in 0..EVENTS_RECORDED {
                    (process.record)(ProcessEvent::ClockBeforeUnixEpoch.into());
                }
                drop(body_running);
                Ok(ExitStatus::Success)
            },
        );

        let written = String::from_utf8(written.lock().unwrap().clone()).unwrap();
        let recorded = written
            .lines()
            .filter(|line| {
                serde_json::from_str::<serde_json::Value>(line).unwrap()["event"]
                    == SPEC_CLOCK_EVENT_NAME
            })
            .count();
        assert_eq!(status, ExitStatus::Success);
        assert_eq!(recorded, EVENTS_RECORDED);
    }

    #[test]
    fn observability_decision_12_a_trace_still_writing_when_its_drain_bound_runs_out_says_so_for_each_file_events_first_and_the_status_stands()
     {
        const SCRATCH_PREFIX: &str = "estafette-trace-undrained";
        let (_scratch_removed_when_the_test_ends, environment) =
            scratch_environment(SCRATCH_PREFIX);
        let run_ended = Arc::new(Mutex::new(()));
        let held_back_files = Arc::clone(&run_ended);
        let trace_effects = TraceEffects {
            create_file: Arc::new(move |_path: &Path| -> io::Result<Box<dyn TraceFile>> {
                Ok(Box::new(HeldBackTraceFile {
                    body_ended: Arc::clone(&held_back_files),
                    written: Arc::default(),
                }))
            }),
            ..TraceEffects::of_the_operating_system(trace_clocks_started_now())
        };
        let standard_error = SharedRecord::default();
        let run_running = run_ended.lock().unwrap();

        let status = run_traced(
            TRACED_COMMAND,
            Tracing::Debug,
            environment,
            CardsDirectoryOverride::Offered(None),
            standard_error.clone(),
            ProcessSetup {
                filesystem: filesystem_of_this_process(),
                effects: &trace_effects,
                bounds: TraceBounds {
                    drain: Duration::ZERO,
                    ..TraceBounds::SPEC
                },
                install_iroh_lines: IROH_LINES_LEFT_OUT,
                record_panics: PANICS_LEFT_UNRECORDED,
            },
            |_directories, process| {
                record_in_the_events_file_alone(process);
                Ok(ExitStatus::Success)
            },
        );

        drop(run_running);
        assert_eq!(status, ExitStatus::Success);
        assert_eq!(
            lines_after_the_announcement(&standard_error),
            [
                spec_not_drained_line(SPEC_EVENTS_FILE_WORD, Duration::ZERO),
                spec_not_drained_line(SPEC_RAW_FILE_WORD, Duration::ZERO)
            ]
        );
    }

    const STAND_IN_SHRINK_REFUSAL: &str = "the file refuses to shrink";
    const STAND_IN_WRITE_REFUSAL: &str = "the file refuses every write";
    const LINES_OF_A_COMMAND_THAT_RECORDS_NOTHING_BESIDES_ITS_START_AND_EXIT: u64 = 2;
    const SPEC_EVENTS_FILE_WORD: &str = "events";
    const SPEC_RAW_FILE_WORD: &str = "raw";
    const STOP_REPORTED_WITHIN: Duration = Duration::from_secs(10);

    /// The line standard error gives, by the lead's ruling on decision 12, for a trace file whose writer did not report its stop within `drain`.
    fn spec_not_drained_line(file_word: &str, drain: Duration) -> String {
        format!(
            "the debug trace did not finish writing its {file_word} file within {} ms of the stop: the file's last lines may be missing",
            drain.as_millis()
        )
    }

    /// The line standard error gives, by the lead's ruling on decision 12, for a trace file the stand-in refused to cut back to its last line.
    fn spec_not_cut_line(file_word: &str) -> String {
        format!(
            "the debug trace could not cut its {file_word} file back to its last line at the stop, so the file ends in zero bytes: {STAND_IN_SHRINK_REFUSAL}"
        )
    }

    /// The line standard error gives, by the lead's ruling on decision 12, for a trace file whose last `dropped` line the stand-in refused, naming the lines it could not count.
    fn spec_loss_unreported_line(file_word: &str, unreported: u64) -> String {
        format!(
            "the debug trace could not write at the stop the count of {unreported} lines it lost or could not write in its {file_word} file: the file does not say they are missing"
        )
    }

    /// The lines standard error holds after its first, the one naming the trace files.
    fn lines_after_the_announcement(standard_error: &SharedRecord) -> Vec<String> {
        String::from_utf8(standard_error.0.lock().unwrap().clone())
            .unwrap()
            .lines()
            .skip(1)
            .map(str::to_owned)
            .collect()
    }

    /// Records one event in the events file and nowhere else, so the file is sized ahead of a line and standard error gains nothing.
    fn record_in_the_events_file_alone(process: &ProcessRecord) {
        if let Some(trace) = &process.trace {
            trace.record(&ProcessEvent::ClockBeforeUnixEpoch.into());
        }
    }

    /// Trace effects that create each events file, as the trace directory names it, through `events_file` and every other file through `raw_file`.
    fn trace_effects_creating(
        events_file: CreateTraceFile,
        raw_file: CreateTraceFile,
    ) -> TraceEffects {
        TraceEffects {
            create_file: Arc::new(move |path: &Path| {
                let file_name = path.file_name().and_then(OsStr::to_str).unwrap_or_default();
                match trace_file_of(file_name) {
                    Some((_, TraceFileKind::Events)) => events_file(path),
                    Some((_, TraceFileKind::Raw)) | None => raw_file(path),
                }
            }),
            ..TraceEffects::of_the_operating_system(trace_clocks_started_now())
        }
    }

    /// Creates trace files that refuse to be cut back to their last line.
    fn uncuttable_trace_files() -> CreateTraceFile {
        Arc::new(|_path: &Path| -> io::Result<Box<dyn TraceFile>> {
            Ok(Box::new(UncuttableTraceFile { sized: 0 }))
        })
    }

    /// Starts each trace writer thread but the first, the events file's as `Trace::start` starts them, whose work is dropped unrun so it never reports its stop.
    fn spawning_no_events_writer() -> SpawnThread {
        let is_events_writer = AtomicBool::new(true);
        let spawn_thread =
            TraceEffects::of_the_operating_system(trace_clocks_started_now()).spawn_thread;
        Arc::new(move |name: &str, work: Box<dyn FnOnce() + Send>| {
            if is_events_writer.swap(false, Ordering::SeqCst) {
                return Ok(());
            }
            spawn_thread(name, work)
        })
    }

    /// Creates trace files that refuse every write.
    fn write_refusing_trace_files() -> CreateTraceFile {
        Arc::new(|_path: &Path| -> io::Result<Box<dyn TraceFile>> {
            Ok(Box::new(WriteRefusingTraceFile))
        })
    }

    /// A trace file that refuses every write and takes every length.
    struct WriteRefusingTraceFile;

    impl TraceFile for WriteRefusingTraceFile {
        fn set_length(&mut self, _length: u64) -> io::Result<()> {
            Ok(())
        }
    }

    impl Write for WriteRefusingTraceFile {
        fn write(&mut self, _bytes: &[u8]) -> io::Result<usize> {
            Err(io::Error::other(STAND_IN_WRITE_REFUSAL))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Creates trace files that refuse every write and refuse to be cut back.
    fn write_refusing_uncuttable_trace_files() -> CreateTraceFile {
        Arc::new(|_path: &Path| -> io::Result<Box<dyn TraceFile>> {
            Ok(Box::new(WriteRefusingUncuttableTraceFile { sized: 0 }))
        })
    }

    /// A trace file that refuses every write and every length but one past the size it was last given.
    struct WriteRefusingUncuttableTraceFile {
        sized: u64,
    }

    impl TraceFile for WriteRefusingUncuttableTraceFile {
        fn set_length(&mut self, length: u64) -> io::Result<()> {
            if length <= self.sized {
                return Err(io::Error::other(STAND_IN_SHRINK_REFUSAL));
            }
            self.sized = length;
            Ok(())
        }
    }

    impl Write for WriteRefusingUncuttableTraceFile {
        fn write(&mut self, _bytes: &[u8]) -> io::Result<usize> {
            Err(io::Error::other(STAND_IN_WRITE_REFUSAL))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// A trace file that refuses every length but one past the size it was last given, discarding what is written to it.
    struct UncuttableTraceFile {
        sized: u64,
    }

    impl TraceFile for UncuttableTraceFile {
        fn set_length(&mut self, length: u64) -> io::Result<()> {
            if length <= self.sized {
                return Err(io::Error::other(STAND_IN_SHRINK_REFUSAL));
            }
            self.sized = length;
            Ok(())
        }
    }

    impl Write for UncuttableTraceFile {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn observability_decision_12_a_trace_whose_two_files_cannot_be_cut_back_at_the_stop_says_so_for_each_file_events_first_and_the_status_stands()
     {
        const SCRATCH_PREFIX: &str = "estafette-trace-not-cut";
        let (_scratch_removed_when_the_test_ends, environment) =
            scratch_environment(SCRATCH_PREFIX);
        let trace_effects =
            trace_effects_creating(uncuttable_trace_files(), uncuttable_trace_files());
        let standard_error = SharedRecord::default();

        let status = run_traced(
            TRACED_COMMAND,
            Tracing::Debug,
            environment,
            CardsDirectoryOverride::Offered(None),
            standard_error.clone(),
            ProcessSetup {
                filesystem: filesystem_of_this_process(),
                effects: &trace_effects,
                bounds: TraceBounds {
                    drain: STOP_REPORTED_WITHIN,
                    ..TraceBounds::SPEC
                },
                install_iroh_lines: IROH_LINES_LEFT_OUT,
                record_panics: PANICS_LEFT_UNRECORDED,
            },
            |_directories, process| {
                record_in_the_events_file_alone(process);
                Ok(ExitStatus::Success)
            },
        );

        assert_eq!(status, ExitStatus::Success);
        assert_eq!(
            lines_after_the_announcement(&standard_error),
            [
                spec_not_cut_line(SPEC_EVENTS_FILE_WORD),
                spec_not_cut_line(SPEC_RAW_FILE_WORD)
            ]
        );
    }

    #[test]
    fn observability_decision_12_an_events_file_that_refuses_the_dropped_line_at_the_stop_says_how_many_lines_it_could_not_count_and_the_status_stands()
     {
        const SCRATCH_PREFIX: &str = "estafette-trace-loss-unreported";
        let (_scratch_removed_when_the_test_ends, environment) =
            scratch_environment(SCRATCH_PREFIX);
        let trace_effects = trace_effects_creating(
            write_refusing_trace_files(),
            TraceEffects::of_the_operating_system(trace_clocks_started_now()).create_file,
        );
        let standard_error = SharedRecord::default();

        let status = run_traced(
            TRACED_COMMAND,
            Tracing::Debug,
            environment,
            CardsDirectoryOverride::Offered(None),
            standard_error.clone(),
            ProcessSetup {
                filesystem: filesystem_of_this_process(),
                effects: &trace_effects,
                bounds: TraceBounds {
                    drain: STOP_REPORTED_WITHIN,
                    ..TraceBounds::SPEC
                },
                install_iroh_lines: IROH_LINES_LEFT_OUT,
                record_panics: PANICS_LEFT_UNRECORDED,
            },
            |_directories, _process| Ok(ExitStatus::Success),
        );

        assert_eq!(status, ExitStatus::Success);
        assert_eq!(
            lines_after_the_announcement(&standard_error),
            [spec_loss_unreported_line(
                SPEC_EVENTS_FILE_WORD,
                LINES_OF_A_COMMAND_THAT_RECORDS_NOTHING_BESIDES_ITS_START_AND_EXIT
            )]
        );
    }

    #[test]
    fn observability_decision_12_an_events_file_that_can_neither_be_cut_back_nor_take_the_dropped_line_says_both_on_standard_error_cut_first_and_the_status_stands()
     {
        const SCRATCH_PREFIX: &str = "estafette-trace-not-cut-and-loss-unreported";
        let (_scratch_removed_when_the_test_ends, environment) =
            scratch_environment(SCRATCH_PREFIX);
        let trace_effects = trace_effects_creating(
            write_refusing_uncuttable_trace_files(),
            TraceEffects::of_the_operating_system(trace_clocks_started_now()).create_file,
        );
        let standard_error = SharedRecord::default();

        let status = run_traced(
            TRACED_COMMAND,
            Tracing::Debug,
            environment,
            CardsDirectoryOverride::Offered(None),
            standard_error.clone(),
            ProcessSetup {
                filesystem: filesystem_of_this_process(),
                effects: &trace_effects,
                bounds: TraceBounds {
                    drain: STOP_REPORTED_WITHIN,
                    ..TraceBounds::SPEC
                },
                install_iroh_lines: IROH_LINES_LEFT_OUT,
                record_panics: PANICS_LEFT_UNRECORDED,
            },
            |_directories, _process| Ok(ExitStatus::Success),
        );

        assert_eq!(status, ExitStatus::Success);
        assert_eq!(
            lines_after_the_announcement(&standard_error),
            [
                spec_not_cut_line(SPEC_EVENTS_FILE_WORD),
                spec_loss_unreported_line(
                    SPEC_EVENTS_FILE_WORD,
                    LINES_OF_A_COMMAND_THAT_RECORDS_NOTHING_BESIDES_ITS_START_AND_EXIT
                )
            ]
        );
    }

    #[test]
    fn observability_decision_12_an_events_file_that_cannot_be_cut_back_beside_a_raw_file_that_drains_is_named_alone_on_standard_error()
     {
        const SCRATCH_PREFIX: &str = "estafette-trace-events-not-cut";
        let (_scratch_removed_when_the_test_ends, environment) =
            scratch_environment(SCRATCH_PREFIX);
        let trace_effects = trace_effects_creating(
            uncuttable_trace_files(),
            TraceEffects::of_the_operating_system(trace_clocks_started_now()).create_file,
        );
        let standard_error = SharedRecord::default();

        let status = run_traced(
            TRACED_COMMAND,
            Tracing::Debug,
            environment,
            CardsDirectoryOverride::Offered(None),
            standard_error.clone(),
            ProcessSetup {
                filesystem: filesystem_of_this_process(),
                effects: &trace_effects,
                bounds: TraceBounds {
                    drain: STOP_REPORTED_WITHIN,
                    ..TraceBounds::SPEC
                },
                install_iroh_lines: IROH_LINES_LEFT_OUT,
                record_panics: PANICS_LEFT_UNRECORDED,
            },
            |_directories, process| {
                record_in_the_events_file_alone(process);
                Ok(ExitStatus::Success)
            },
        );

        assert_eq!(status, ExitStatus::Success);
        assert_eq!(
            lines_after_the_announcement(&standard_error),
            [spec_not_cut_line(SPEC_EVENTS_FILE_WORD)]
        );
    }

    #[test]
    fn observability_decision_12_an_events_file_whose_writer_never_reports_and_a_raw_file_that_cannot_be_cut_back_are_each_named_events_first()
     {
        const SCRATCH_PREFIX: &str = "estafette-trace-undrained-and-not-cut";
        let (_scratch_removed_when_the_test_ends, environment) =
            scratch_environment(SCRATCH_PREFIX);
        let trace_effects = TraceEffects {
            spawn_thread: spawning_no_events_writer(),
            ..trace_effects_creating(uncuttable_trace_files(), uncuttable_trace_files())
        };
        let standard_error = SharedRecord::default();

        let status = run_traced(
            TRACED_COMMAND,
            Tracing::Debug,
            environment,
            CardsDirectoryOverride::Offered(None),
            standard_error.clone(),
            ProcessSetup {
                filesystem: filesystem_of_this_process(),
                effects: &trace_effects,
                bounds: TraceBounds {
                    drain: STOP_REPORTED_WITHIN,
                    ..TraceBounds::SPEC
                },
                install_iroh_lines: IROH_LINES_LEFT_OUT,
                record_panics: PANICS_LEFT_UNRECORDED,
            },
            |_directories, _process| Ok(ExitStatus::Success),
        );

        assert_eq!(status, ExitStatus::Success);
        assert_eq!(
            lines_after_the_announcement(&standard_error),
            [
                spec_not_drained_line(SPEC_EVENTS_FILE_WORD, STOP_REPORTED_WITHIN),
                spec_not_cut_line(SPEC_RAW_FILE_WORD)
            ]
        );
    }

    #[test]
    fn observability_decision_12_an_events_file_holding_nothing_past_its_last_line_is_never_said_to_end_in_zero_bytes_while_the_raw_file_sized_past_its_line_is()
     {
        const SCRATCH_PREFIX: &str = "estafette-trace-nothing-past-the-last-line";
        let (_scratch_removed_when_the_test_ends, environment) =
            scratch_environment(SCRATCH_PREFIX);
        let trace_effects = trace_effects_creating(
            TraceEffects::of_the_operating_system(trace_clocks_started_now()).create_file,
            uncuttable_trace_files(),
        );
        let standard_error = SharedRecord::default();

        let status = run_traced(
            TRACED_COMMAND,
            Tracing::Debug,
            environment,
            CardsDirectoryOverride::Offered(None),
            standard_error.clone(),
            ProcessSetup {
                filesystem: filesystem_of_this_process(),
                effects: &trace_effects,
                bounds: TraceBounds {
                    drain: STOP_REPORTED_WITHIN,
                    ..TraceBounds::SPEC
                },
                install_iroh_lines: IROH_LINES_LEFT_OUT,
                record_panics: PANICS_LEFT_UNRECORDED,
            },
            |_directories, _process| Ok(ExitStatus::Success),
        );

        assert_eq!(status, ExitStatus::Success);
        assert_eq!(
            lines_after_the_announcement(&standard_error),
            [spec_not_cut_line(SPEC_RAW_FILE_WORD)]
        );
    }

    #[test]
    fn observability_decision_7_a_traced_command_whose_iroh_lines_cannot_be_installed_fails_before_it_runs_saying_why_after_the_announcement()
     {
        const SCRATCH_PREFIX: &str = "estafette-iroh-lines-refused";
        const SPEC_REFUSAL_OPENING: &str =
            "cannot write iroh's own lines into the raw trace file: ";
        const SPEC_REFUSAL_CLOSING: &str = "; run with --no-debug to write no trace";
        let (_scratch_removed_when_the_test_ends, environment) =
            scratch_environment(SCRATCH_PREFIX);
        drop(tracing::subscriber::set_global_default(
            tracing::subscriber::NoSubscriber::default(),
        ));
        let standard_error = SharedRecord::default();
        let command_ran = AtomicBool::new(false);

        let status = run_traced(
            TRACED_COMMAND,
            Tracing::Debug,
            environment,
            CardsDirectoryOverride::Offered(None),
            standard_error.clone(),
            ProcessSetup {
                filesystem: filesystem_of_this_process(),
                effects: &TraceEffects::of_the_operating_system(trace_clocks_started_now()),
                bounds: TraceBounds::SPEC,
                install_iroh_lines: iroh_lines::install,
                record_panics: PANICS_LEFT_UNRECORDED,
            },
            |_directories, _process| {
                command_ran.store(true, Ordering::SeqCst);
                Ok(ExitStatus::Success)
            },
        );

        assert_eq!(status, ExitStatus::Failure);
        assert!(!command_ran.load(Ordering::SeqCst));
        let after_the_announcement = lines_after_the_announcement(&standard_error);
        let [refusal] = after_the_announcement.as_slice() else {
            panic!("one line after the announcement: {after_the_announcement:?}");
        };
        assert!(refusal.starts_with(SPEC_REFUSAL_OPENING), "{refusal}");
        assert!(refusal.ends_with(SPEC_REFUSAL_CLOSING), "{refusal}");
    }

    /// The events file lines of every run the environment's trace directory holds, each parsed.
    fn events_lines_under(
        environment: &impl Fn(Variable) -> Option<OsString>,
    ) -> Vec<serde_json::Value> {
        let directory = TraceDirectory::resolve(environment).unwrap().path();
        std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .and_then(OsStr::to_str)
                    .and_then(trace_file_of)
                    .is_some_and(|(_, kind)| kind == TraceFileKind::Events)
            })
            .flat_map(|path| {
                std::fs::read_to_string(path)
                    .unwrap()
                    .lines()
                    .map(|line| serde_json::from_str(line).unwrap())
                    .collect::<Vec<serde_json::Value>>()
            })
            .collect()
    }

    #[test]
    fn observability_decision_9_a_traced_command_records_its_start_with_the_version_and_command_first_and_its_exit_status_last()
     {
        const SCRATCH_PREFIX: &str = "estafette-start-and-exit";
        const SPEC_COMMAND: &str = "doctor";
        let (_scratch_removed_when_the_test_ends, environment) =
            scratch_environment(SCRATCH_PREFIX);

        let status = run_traced(
            TracedCommand::NamingItsNetwork(SPEC_COMMAND),
            Tracing::Debug,
            &environment,
            CardsDirectoryOverride::Offered(None),
            io::sink(),
            ProcessSetup {
                filesystem: filesystem_of_this_process(),
                effects: &TraceEffects::of_the_operating_system(trace_clocks_started_now()),
                bounds: TraceBounds::SPEC,
                install_iroh_lines: IROH_LINES_LEFT_OUT,
                record_panics: PANICS_LEFT_UNRECORDED,
            },
            |_directories, process| {
                (process.record)(ProcessEvent::ClockBeforeUnixEpoch.into());
                Ok(ExitStatus::DoctorFoundFailedCheck)
            },
        );

        let lines = events_lines_under(&environment);
        let events: Vec<&serde_json::Value> = lines.iter().map(|line| &line["event"]).collect();
        assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
        assert_eq!(
            events,
            [
                "process.started",
                "process.clock_before_unix_epoch",
                "process.exited"
            ]
        );
        assert_eq!(lines[0]["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(lines[0]["command"], SPEC_COMMAND);
        assert_eq!(lines[2]["status"], 3);
    }

    static PANIC_HOOK_HELD: Mutex<()> = Mutex::new(());

    /// The panic hook's report of a flush that left a trace file unfinished, by spec/observability.md decisions 3 and 12, through `run_traced`.
    mod panic_hook_reports_its_flush {
        include!("../tests/panic_hook/reports_its_flush.rs");
    }

    /// The panic hook's end when the panic was raised while the run record held standard error, by spec/observability.md decision 12, through `run_traced`.
    mod panic_hook_ends_with_standard_error_held {
        include!("../tests/panic_hook/ends_with_standard_error_held.rs");
    }

    #[test]
    fn observability_decision_9_a_panic_writes_its_source_location_and_never_its_message_to_the_events_file_before_it_goes_on()
     {
        const SCRATCH_PREFIX: &str = "estafette-panic-location";
        const PANIC_MESSAGE: &str = "a panic message no events file may hold";
        let _hook_held = PANIC_HOOK_HELD
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let (_scratch_removed_when_the_test_ends, environment) =
            scratch_environment(SCRATCH_PREFIX);
        let trace = start_trace(
            Tracing::Debug,
            &environment,
            filesystem_of_this_process(),
            &TraceEffects::of_the_operating_system(trace_clocks_started_now()),
            TraceBounds::SPEC,
        )
        .unwrap()
        .unwrap();
        let hook_before = std::panic::take_hook();
        let (read_when_the_panic_went_on, events_text) = std::sync::mpsc::channel();
        let events_file = trace.files().events.clone();
        std::panic::set_hook(Box::new(move |_panic| {
            drop(read_when_the_panic_went_on.send(std::fs::read_to_string(&events_file).unwrap()));
        }));
        record_panic_locations(Arc::clone(&trace), Arc::new(|_event| {}));

        let panic_line = line!() + 1;
        let panicked = std::thread::spawn(|| panic!("{PANIC_MESSAGE}")).join();
        std::panic::set_hook(hook_before);

        let events_text = events_text.try_recv().unwrap();
        let lines: Vec<serde_json::Value> = events_text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert!(panicked.is_err());
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0]["event"], "process.panicked");
        assert_eq!(lines[0]["file"], file!());
        assert_eq!(lines[0]["line"], panic_line);
        assert!(!events_text.contains(PANIC_MESSAGE), "{events_text}");
    }

    #[test]
    fn observability_decision_9_a_panic_the_process_survives_leaves_both_trace_files_open_for_its_later_events_and_its_stop()
     {
        const SCRATCH_PREFIX: &str = "estafette-panic-survived";
        let _hook_held = PANIC_HOOK_HELD
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let (_scratch_removed_when_the_test_ends, environment) =
            scratch_environment(SCRATCH_PREFIX);
        let trace = start_trace(
            Tracing::Debug,
            &environment,
            filesystem_of_this_process(),
            &TraceEffects::of_the_operating_system(trace_clocks_started_now()),
            TraceBounds::SPEC,
        )
        .unwrap()
        .unwrap();
        let hook_before = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_panic| {}));
        record_panic_locations(Arc::clone(&trace), Arc::new(|_event| {}));

        let panicked = std::thread::spawn(|| panic!("a panic the process survives")).join();
        std::panic::set_hook(hook_before);
        trace.record(&ProcessEvent::InputEnded.into());
        let stops = trace.finish();

        let events_text = std::fs::read_to_string(&trace.files().events).unwrap();
        let names: Vec<serde_json::Value> = events_text
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()["event"].clone())
            .collect();
        assert!(panicked.is_err());
        assert_eq!(names, ["process.panicked", "process.input_ended"]);
        assert!(
            matches!(stops, [TraceStop::Drained, TraceStop::Drained]),
            "{stops:?}"
        );
    }

    #[test]
    fn observability_decision_9_each_command_name_process_started_writes_is_the_one_the_command_line_parses_it_by()
     {
        const NETWORK: &str = "lab";
        const HANDLE: &str = "bob";
        const BODY: &str = "hello";
        #[cfg(feature = "relay")]
        const RELAY_BIND_ADDRESS: &str = "127.0.0.1";
        #[cfg(feature = "relay")]
        const RELAY_DOMAIN: &str = "relay.example";
        let command_line = EstafetteArguments::command();
        let traced = [
            ServingCommand::Mcp.name(),
            ServingCommand::Doctor.name(),
            ServingCommand::ShowPeers.name(),
            observer::TAIL_COMMAND,
            observer::TEST_SEND_COMMAND,
            #[cfg(feature = "relay")]
            infra::RUN_INFRASTRUCTURE_COMMAND,
        ];
        let observer_lines = [
            vec![ServingCommand::ShowPeers.name(), NETWORK],
            vec![observer::TAIL_COMMAND, NETWORK],
            vec![observer::TEST_SEND_COMMAND, NETWORK, HANDLE, BODY],
        ];

        let unparsed: Vec<&str> = traced
            .into_iter()
            .filter(|name| command_line.find_subcommand(name).is_none())
            .collect();
        let observer_names: Vec<&str> = observer_lines
            .iter()
            .map(|line| {
                let arguments = std::iter::once("estafette").chain(line.iter().copied());
                let Command::Observer(command) = EstafetteArguments::try_parse_from(arguments)
                    .unwrap()
                    .command
                else {
                    panic!("{line:?} parses as an observer command");
                };
                command.name()
            })
            .collect();

        let command_lines_that_start_an_endpoint: Vec<Vec<&str>> = [
            vec![ServingCommand::Mcp.name(), NETWORK],
            vec![ServingCommand::Doctor.name(), NETWORK],
            #[cfg(feature = "relay")]
            vec![
                infra::RUN_INFRASTRUCTURE_COMMAND,
                NETWORK,
                RELAY_BIND_ADDRESS,
                RELAY_DOMAIN,
            ],
        ]
        .into_iter()
        .chain(observer_lines.iter().cloned())
        .collect();

        assert_eq!(unparsed, Vec::<&str>::new());
        assert_eq!(observer_names, observer_lines.map(|line| line[0]).to_vec());
        assert_eq!(
            command_names_process_started_wrote(&command_lines_that_start_an_endpoint),
            command_lines_that_start_an_endpoint
                .iter()
                .map(|line| line[0])
                .collect::<Vec<_>>()
        );
    }

    /// The `command` of the `process.started` line that running each command line writes, each run on a scratch machine with no network configured.
    fn command_names_process_started_wrote(command_lines: &[Vec<&str>]) -> Vec<String> {
        const SCRATCH_PREFIX: &str = "estafette-started-command-name";
        command_lines
            .iter()
            .map(|line| {
                let (_scratch_removed_when_the_test_ends, environment) =
                    scratch_environment(SCRATCH_PREFIX);
                let arguments = std::iter::once("estafette").chain(line.iter().copied());
                run_command(
                    EstafetteArguments::try_parse_from(arguments)
                        .unwrap()
                        .command,
                    &environment,
                    ProcessSetup {
                        filesystem: filesystem_of_this_process(),
                        effects: &TraceEffects::of_the_operating_system(trace_clocks_started_now()),
                        bounds: TraceBounds::SPEC,
                        install_iroh_lines: IROH_LINES_LEFT_OUT,
                        record_panics: PANICS_LEFT_UNRECORDED,
                    },
                );
                events_lines_under(&environment)[0]["command"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect()
    }

    static PANIC_HOOK_SET: AtomicBool = AtomicBool::new(false);

    #[test]
    fn observability_decision_9_the_panic_hook_is_set_under_debug_alone() {
        const SCRATCH_PREFIX: &str = "estafette-panic-hook-set";
        let (_scratch_removed_when_the_test_ends, environment) =
            scratch_environment(SCRATCH_PREFIX);

        let set_under = [Tracing::NoDebug, Tracing::Debug].map(|tracing| {
            PANIC_HOOK_SET.store(false, Ordering::SeqCst);
            run_traced(
                TRACED_COMMAND,
                tracing,
                &environment,
                CardsDirectoryOverride::Offered(None),
                io::sink(),
                ProcessSetup {
                    filesystem: filesystem_of_this_process(),
                    effects: &TraceEffects::of_the_operating_system(trace_clocks_started_now()),
                    bounds: TraceBounds::SPEC,
                    install_iroh_lines: IROH_LINES_LEFT_OUT,
                    record_panics: |_trace, _standard_error| {
                        PANIC_HOOK_SET.store(true, Ordering::SeqCst);
                    },
                },
                |_directories, _process| Ok(ExitStatus::Success),
            );
            PANIC_HOOK_SET.load(Ordering::SeqCst)
        });

        assert_eq!(set_under, [false, true]);
    }

    #[derive(Clone, Default)]
    struct SharedRecord(Arc<Mutex<Vec<u8>>>);

    impl Write for SharedRecord {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Runs the network command line on the scratch machine and returns what it wrote to standard output.
    #[cfg(feature = "relay")]
    fn run_on_scratch_network(
        environment: &impl Fn(Variable) -> Option<OsString>,
        arguments: &[&str],
    ) -> String {
        const SECRET_SEED_BYTE: u8 = 3;
        let command_line = std::iter::once("estafette").chain(arguments.iter().copied());
        let Command::Network { command } = EstafetteArguments::try_parse_from(command_line)
            .unwrap()
            .command
        else {
            panic!("{arguments:?} parses as a network command");
        };
        let directories = Directories::establish(
            environment,
            &filesystem_of_this_process(),
            CardsDirectoryOverride::Offered(None),
        )
        .unwrap();
        let mut printed = Vec::new();
        network::run(
            &command,
            &NetworkSources {
                directories: &directories,
                handed: HandedValues::default(),
            },
            &filesystem_of_this_process(),
            |bytes| *bytes = [SECRET_SEED_BYTE; KEY_LEN],
            SECONDS_AFTER_EPOCH,
            &mut printed,
            &mut Vec::new(),
        )
        .unwrap();
        String::from_utf8(printed).unwrap()
    }

    /// The infrastructure command for network `lab` on a loopback address, its domain `relay.example`.
    #[cfg(feature = "relay")]
    fn run_infrastructure_of_lab() -> InfrastructureCommand {
        let Command::Infrastructure(infrastructure) = EstafetteArguments::try_parse_from([
            "estafette",
            "run-infrastructure",
            "lab",
            "127.0.0.1",
            "relay.example",
        ])
        .unwrap()
        .command
        else {
            panic!("run-infrastructure parses as the infrastructure command");
        };
        infrastructure
    }

    /// The trace effects of a disk on which no trace file can be made.
    #[cfg(feature = "relay")]
    fn trace_effects_of_a_full_disk() -> TraceEffects {
        TraceEffects {
            create_file: Arc::new(|_path| Err(io::ErrorKind::StorageFull.into())),
            ..TraceEffects::of_the_operating_system(trace_clocks_started_now())
        }
    }

    /// What a run of a host left: how it ended, what it printed and the lines of its standard error.
    #[cfg(feature = "relay")]
    struct HostRun {
        status: u8,
        printed: String,
        told: Vec<String>,
    }

    /// The command line of a prepared host on the loopback address, serving behind a proxy that reaches it on the port.
    #[cfg(feature = "relay")]
    fn run_prepared_host_behind_a_proxy(port: u16) -> PreparedHostCommand {
        let port = port.to_string();
        let Command::PreparedHost(prepared) = EstafetteArguments::try_parse_from([
            "estafette",
            "run-prepared-host",
            "127.0.0.1",
            "--behind-proxy",
            &port,
        ])
        .unwrap()
        .command
        else {
            panic!("run-prepared-host parses as the prepared host command");
        };
        prepared
    }

    /// Runs the host command that `run` calls, on the given trace effects.
    #[cfg(feature = "relay")]
    fn host_run_on(
        trace_effects: &TraceEffects,
        run: impl FnOnce(&mut Vec<u8>, SharedRecord, ProcessSetup<'_>) -> ExitStatus,
    ) -> HostRun {
        let mut printed = Vec::new();
        let recorded = SharedRecord::default();
        let status = run(
            &mut printed,
            recorded.clone(),
            ProcessSetup {
                filesystem: filesystem_of_this_process(),
                effects: trace_effects,
                bounds: TraceBounds::SPEC,
                install_iroh_lines: IROH_LINES_LEFT_OUT,
                record_panics: PANICS_LEFT_UNRECORDED,
            },
        );
        let recorded = String::from_utf8(recorded.0.lock().unwrap().clone()).unwrap();
        HostRun {
            status: u8::from(status),
            printed: String::from_utf8(printed).unwrap(),
            told: recorded.lines().map(str::to_owned).collect(),
        }
    }

    #[cfg(feature = "relay")]
    #[test]
    fn spec_3_14_run_infrastructure_without_a_certificate_prints_the_host_line_and_exits_1() {
        const SCRATCH_PREFIX: &str = "estafette-infra-main";
        let (_scratch_removed_when_the_test_ends, environment) =
            scratch_environment(SCRATCH_PREFIX);
        run_on_scratch_network(&environment, &["network", "create", "lab"]);

        let run = host_run_on(
            &TraceEffects::of_the_operating_system(trace_clocks_started_now()),
            |printed, told, setup| {
                run_infrastructure_command(
                    run_infrastructure_of_lab(),
                    &environment,
                    printed,
                    told,
                    setup,
                )
            },
        );

        assert_eq!(run.status, 1);
        assert_eq!(run.printed.lines().count(), 1);
        assert!(run.printed.starts_with("estafette-host-1:"));
        assert!(
            run.told
                .iter()
                .any(|line| line.contains("holds no certificate")),
            "{:?}",
            run.told
        );
    }

    #[cfg(feature = "relay")]
    #[test]
    fn observability_decision_3_a_host_whose_trace_directory_takes_no_file_starts_all_the_same_and_says_so_in_one_line()
     {
        const SCRATCH_PREFIX: &str = "estafette-host-without-a-trace";
        let (_scratch_removed_when_the_test_ends, environment) =
            scratch_environment(SCRATCH_PREFIX);
        run_on_scratch_network(&environment, &["network", "create", "lab"]);

        let run = host_run_on(&trace_effects_of_a_full_disk(), |printed, told, setup| {
            run_infrastructure_command(
                run_infrastructure_of_lab(),
                &environment,
                printed,
                told,
                setup,
            )
        });

        let [no_trace, no_certificate] = run.told.as_slice() else {
            panic!(
                "a line on the trace and the refusal of the certificate: {:?}",
                run.told
            );
        };
        assert!(
            no_trace.starts_with("no debug trace is written: cannot create the trace file "),
            "{no_trace}"
        );
        assert!(
            no_certificate.contains("holds no certificate"),
            "{no_certificate}"
        );
        assert!(run.printed.starts_with("estafette-host-1:"));
        assert_eq!(run.status, 1);
    }

    #[cfg(feature = "relay")]
    #[test]
    fn observability_decision_3_a_prepared_host_whose_trace_directory_takes_no_file_starts_all_the_same_and_says_so_in_one_line()
     {
        const SCRATCH_PREFIX: &str = "estafette-prepared-host-without-a-trace";
        let (_scratch_removed_when_the_test_ends, scratch_variables) =
            scratch_environment(SCRATCH_PREFIX);
        run_on_scratch_network(&scratch_variables, &["network", "create", "lab"]);
        let setup_line = run_on_scratch_network(
            &scratch_variables,
            &["network", "prepare-host", "lab", "relay.example"],
        );
        let environment = |variable: Variable| match variable {
            host_setup::HOST_SETUP_VARIABLE => Some(OsString::from(setup_line.trim_end())),
            _ => scratch_variables(variable),
        };
        let proxy_port_taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let prepared =
            run_prepared_host_behind_a_proxy(proxy_port_taken.local_addr().unwrap().port());

        let run = host_run_on(&trace_effects_of_a_full_disk(), |printed, told, setup| {
            run_prepared_host_command(&prepared, environment, printed, told, setup)
        });

        let [no_trace, no_relay] = run.told.as_slice() else {
            panic!(
                "a line on the trace and the refusal of the taken port: {:?}",
                run.told
            );
        };
        assert!(
            no_trace.starts_with("no debug trace is written: cannot create the trace file "),
            "{no_trace}"
        );
        assert!(
            no_relay.starts_with("the embedded relay did not start: "),
            "{no_relay}"
        );
        assert!(run.printed.starts_with("estafette-host-1:"));
        assert_eq!(run.status, 1);
    }

    #[cfg(feature = "relay")]
    #[test]
    fn spec_3_14_a_prepared_host_whose_standing_network_file_takes_no_write_says_so_and_goes_on() {
        const SCRATCH_PREFIX: &str = "estafette-prepared-host-with-a-standing-file";
        let (scratch, scratch_variables) = scratch_environment(SCRATCH_PREFIX);
        run_on_scratch_network(&scratch_variables, &["network", "create", "lab"]);
        let networks = scratch.0.join("c/estafette/networks");
        let file_without_the_host = std::fs::read_to_string(networks.join("lab.toml")).unwrap();
        let setup_line = run_on_scratch_network(
            &scratch_variables,
            &["network", "prepare-host", "lab", "relay.example"],
        );
        std::fs::write(networks.join("lab.toml"), file_without_the_host).unwrap();
        let environment = |variable: Variable| match variable {
            host_setup::HOST_SETUP_VARIABLE => Some(OsString::from(setup_line.trim_end())),
            _ => scratch_variables(variable),
        };
        let proxy_port_taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let prepared =
            run_prepared_host_behind_a_proxy(proxy_port_taken.local_addr().unwrap().port());

        set_mode(&networks, 0o500);
        let run = host_run_on(
            &TraceEffects::of_the_operating_system(trace_clocks_started_now()),
            |printed, told, setup| {
                run_prepared_host_command(&prepared, environment, printed, told, setup)
            },
        );
        set_mode(&networks, 0o700);

        let [_debug_trace, not_named, no_relay] = run.told.as_slice() else {
            panic!(
                "the trace, a line on the network file and the refusal of the taken port: {:?}",
                run.told
            );
        };
        assert!(
            not_named.starts_with("cannot write this host into ")
                && not_named.ends_with("; the host goes on"),
            "{not_named}"
        );
        assert!(
            no_relay.starts_with("the embedded relay did not start: "),
            "{no_relay}"
        );
    }

    /// Runs `run-infrastructure` for a new network `lab` with a runtime base of its own, once `lay_out` has left it as the test wants it.
    #[cfg(feature = "relay")]
    fn host_run_with_a_runtime_base(prefix: &str, lay_out: impl FnOnce(&Path)) -> HostRun {
        let (scratch, scratch_variables) = scratch_environment(prefix);
        run_on_scratch_network(&scratch_variables, &["network", "create", "lab"]);
        let runtime_base = scratch.0.join("runtime-base");
        std::fs::create_dir(&runtime_base).unwrap();
        lay_out(&runtime_base);
        let environment = |variable: Variable| match variable {
            Variable::RuntimeDirectory => Some(runtime_base.clone().into_os_string()),
            _ => scratch_variables(variable),
        };
        host_run_on(
            &TraceEffects::of_the_operating_system(trace_clocks_started_now()),
            |printed, told, setup| {
                run_infrastructure_command(
                    run_infrastructure_of_lab(),
                    environment,
                    printed,
                    told,
                    setup,
                )
            },
        )
    }

    /// Sets the permission bits of the directory.
    #[cfg(feature = "relay")]
    fn set_mode(directory: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;

        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[cfg(feature = "relay")]
    #[test]
    fn spec_3_3_a_host_whose_runtime_directory_cannot_be_made_starts_without_it() {
        const SCRATCH_PREFIX: &str = "estafette-host-without-a-runtime-directory";

        let run = host_run_with_a_runtime_base(SCRATCH_PREFIX, |runtime_base| {
            set_mode(runtime_base, 0o500);
        });

        assert!(
            run.told
                .last()
                .is_some_and(|line| line.contains("holds no certificate")),
            "{:?}",
            run.told
        );
        assert!(run.printed.starts_with("estafette-host-1:"));
    }

    #[cfg(feature = "relay")]
    #[test]
    fn spec_3_3_a_host_whose_runtime_directory_others_can_enter_is_refused_before_it_serves() {
        use estafette::dirs::DirectoryFilesystem;

        const SCRATCH_PREFIX: &str = "estafette-host-with-an-open-runtime-directory";

        let run = host_run_with_a_runtime_base(SCRATCH_PREFIX, |runtime_base| {
            let user_id = filesystem_of_this_process().user_id();
            let standing = runtime_base.join(format!("estafette-{user_id}"));
            std::fs::create_dir(&standing).unwrap();
            set_mode(&standing, 0o755);
        });

        assert!(
            run.told.last().is_some_and(
                |line| line.contains("mode 0755, which grants access to group or other")
            ),
            "{:?}",
            run.told
        );
        assert_eq!(run.printed, "");
        assert_eq!(run.status, 1);
    }

    /// Runs the command line on a scratch machine and returns the environment variables the process looked up.
    fn variables_looked_up_by(arguments: &[&str]) -> Vec<Variable> {
        const SCRATCH_PREFIX: &str = "estafette-variables-looked-up";
        let (scratch, scratch_variables) = scratch_environment(SCRATCH_PREFIX);
        let looked_up = Mutex::new(Vec::new());
        let environment = |variable: Variable| {
            looked_up.lock().unwrap().push(variable);
            match variable {
                Variable::CardsDirectory => {
                    Some(scratch.0.join("cards-that-refuse").into_os_string())
                }
                _ => scratch_variables(variable),
            }
        };
        let command = EstafetteArguments::try_parse_from(arguments)
            .unwrap()
            .command;

        run_command(
            command,
            environment,
            ProcessSetup {
                filesystem: filesystem_of_this_process(),
                effects: &TraceEffects::of_the_operating_system(trace_clocks_started_now()),
                bounds: TraceBounds::SPEC,
                install_iroh_lines: IROH_LINES_LEFT_OUT,
                record_panics: PANICS_LEFT_UNRECORDED,
            },
        );

        looked_up.into_inner().unwrap()
    }

    /// Spec 3.3, spec:534: every command that reads cards looks up the cards directory variable, `show-peers` and `tail` among them by decision 12 of spec/network-on-one-machine.md.
    #[test]
    fn spec_3_3_every_command_that_reads_cards_looks_up_the_cards_directory_variable() {
        for command in ["show-peers", "tail", "list-cards"] {
            let looked_up = variables_looked_up_by(&["estafette", command, "lab"]);

            assert!(
                looked_up.contains(&Variable::CardsDirectory),
                "{command} looked up {looked_up:?}"
            );
        }
    }

    const JOINED_NETWORK_NAME: &str = "lab";
    const JOINED_OWNER_KEY_BYTE: u8 = 1;
    const JOINED_HOST_KEY_BYTE: u8 = 2;
    const JOINED_HOST_RELAY: &str = "https://relay-one.example/";

    /// Spec 3.3: the `Debug` text of a parsed `network join` command line never carries the invitation's secret, in hexadecimal of either case or as a list of byte values.
    #[test]
    fn the_debug_text_of_a_parsed_network_join_command_line_never_carries_the_secret_spec_3_3() {
        for case in 0..SECRET_DEBUG_CASES {
            let mut draws = Draws::seeded(case);
            let secret_bytes: [u8; KEY_LEN] = std::array::from_fn(|_| draws.byte());
            let invitation = estafette::wire::Invitation {
                v: estafette::wire::Version::CURRENT,
                network: JOINED_NETWORK_NAME.to_owned(),
                secret: estafette::crypto::NetworkSecret::from_bytes(secret_bytes),
                owner: estafette::wire::WirePublicKey::from_bytes([JOINED_OWNER_KEY_BYTE; KEY_LEN]),
                hosts: vec![estafette::wire::HostAddr {
                    v: estafette::wire::Version::CURRENT,
                    id: estafette::wire::WirePublicKey::from_bytes([JOINED_HOST_KEY_BYTE; KEY_LEN]),
                    relay: estafette::wire::WireRelayUrl::try_from(JOINED_HOST_RELAY.to_owned())
                        .unwrap(),
                }],
            };
            let invitation_text = estafette::invite::render_invitation(&invitation).unwrap();

            let parsed = EstafetteArguments::try_parse_from([
                "estafette",
                "network",
                "join",
                invitation_text.as_str(),
            ])
            .unwrap();
            let debug_text = format!("{parsed:?}");

            for form in text_forms_of(&secret_bytes) {
                assert!(!debug_text.contains(&form), "case {case}: {debug_text}");
            }
        }
    }
}
