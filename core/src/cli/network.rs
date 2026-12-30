use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use clap::Subcommand;
use iroh::{PublicKey, RelayUrl, SecretKey};

use super::handed::{
    HandedRefused, HandedValues, INVITATION_VARIABLE, NetworkSources, OWNER_KEY_VARIABLE,
    OWNER_LINE_PREFIX, owner_line_of,
};
use super::host_setup::{
    AnotherHostStands, KeptHost, add_prepared_host, left_to_do_for, parse_new_host_domain,
    prepare_host_long_about, record_prepared_host, write_setup_line,
};
use super::infra::{RelayDomain, start_from_the_hosts_files};
use crate::cli::cards::{CardRegistryReader, NETWORK_HELP};
use crate::cli::lines::add_host_command;
use crate::config::{
    AcceptedValue, COMMAND_LOCK_WAIT, ConfigError, HOST_ID_FIELD, Host, NetworkConfig, OWNER_FIELD,
    RelayChange, SECRET_FIELD, StandingNetworkFiles, write_no_network_here,
};
use crate::crypto::{
    HOST_CERTIFICATE_HEX_CHARS, KEY_LEN, render_host_certificate, sign_host_certificate,
};
use crate::dirs::{
    CardsDirectoryOverride, Directories, DirectoriesError, DirectoryFilesystem, FileTextReader,
    OperatingSystemFilesystem, network_config_file_name, owner_key_file_name, told_with_its_act,
};
use crate::event::{
    CLOCK_BEFORE_UNIX_EPOCH, Event, ExitStatus, HeldInMemory, ProcessEvent, told_of_the_first_host,
    write_run_record,
};
use crate::handle::{Handle, HandleError, LOCAL_NETWORK};
use crate::invite::{
    HOST_LINE_PREFIX, INVITATION_PREFIX, InviteError, parse_host_line, parse_invitation,
    render_invitation,
};
use crate::keeper::KeeperRefusal;
use crate::keys::{
    KeyError, generate_network_secret, generate_secret_key, parse_network_secret, parse_public_key,
    parse_secret_key, render_network_secret, render_public_key, render_secret_key,
};
use crate::program::{Program, ToldByAProgram};
use crate::session_start::{NetworkKeeping, SessionNetwork};
use crate::wire::{self, HostAddr, Invitation, Version};
use estafette_private_entry::{LeftBehind, OWNER_ONLY_FILE_MODE, write_new_file_atomically};
use estafette_trace::Variable;

mod handed_invitation;
mod kept_here;

pub use handed_invitation::{HandedInvitation, InvitationRefused, InvitationUnreadable, NameGiven};
pub use kept_here::{
    InvitedAndNotHere, NetworkFound, NetworkNamed, WorkedOn, network_found, network_that_came,
};

const CREATE_ABOUT: &str = "Create a network on this machine";
const JOIN_ABOUT: &str = "Join a network from an invitation";
const ADD_HOST_ABOUT: &str = "Add a host to a configured network";
const SHOW_INVITATION_ABOUT: &str = "Print the invitation of a configured network";
const SHOW_OWNER_KEY_ABOUT: &str = "Print the owner key of a network created here";
const CERTIFY_ABOUT: &str = "Sign a host's node id with the owner key";
const PREPARE_HOST_ABOUT: &str = "Make a new host and print the line it starts from";
const REFUSAL_AND_LEFT_BEHIND_JOINER: &str = "; ";
/// Where the guide is read, before the name of one of its sections.
pub(super) const GUIDE_ADDRESS: &str =
    "https://github.com/the-agents-of-anarchy/estafette/tree/main/guide";
/// The guide's section that tells how to set up a host.
const GUIDE_SECTION_ON_A_HOST: &str = "#set-up-a-host";
/// The guide's section that tells how a session comes to serve one of several networks.
const GUIDE_SECTION_ON_SEVERAL_NETWORKS: &str = "#use-more-than-one-network";

/// What a refusal of the invitation typed names in place of a file, since none stands.
const THE_INVITATION: &str = "the invitation";

/// That the guide shows how to set up a host and to start it, for a sentence that names no command for that.
pub(super) fn as_the_guide_shows() -> String {
    format!("as {GUIDE_ADDRESS}{GUIDE_SECTION_ON_A_HOST} shows")
}

/// The help of the name a command that serves one network can do without.
#[must_use]
pub fn network_to_serve_help(command: ServingCommand) -> String {
    let (purpose, else_a_new_one, where_none_is_here) = match command.where_none_stands() {
        WhereNoneStands::MakeOne => (
            "serve",
            format!(", else a new network `{LOCAL_NETWORK}`"),
            String::new(),
        ),
        WhereNoneStands::SayNoneIsHere => (
            "check",
            String::new(),
            format!(
                ". Where no network is here yet, `{LOCAL_NETWORK}` or no name passes and says so"
            ),
        ),
        WhereNoneStands::End => ("look into", String::new(), String::new()),
    };
    format!(
        "The network to {purpose}, which must exist. Without a name: `{LOCAL_NETWORK}`, else the only network here{else_a_new_one}. With several and none named `{LOCAL_NETWORK}`, name one{where_none_is_here}. {}",
        invitation_help()
    )
}

/// The help of the name of the network a test message is sent on.
#[must_use]
pub fn network_to_send_on_help() -> String {
    format!("The network to send on. {}", invitation_help())
}

/// What the help of a command's network says of the invitation.
fn invitation_help() -> String {
    format!(
        "Where {INVITATION_VARIABLE} holds an invitation: the network it invites to and no other, joined here first"
    )
}

/// The long help of the create command.
fn create_long_about() -> String {
    format!(
        "Create a network on this machine.\n\nReads: whether a configuration file of that name exists.\nProduces: the network configuration file and the owner key file, both readable by you alone; the run record on stderr. The configuration names no host yet, so there is no invitation until it has a host.\nRefuses: a network name that breaks this rule: {}; a network that already has a configuration file or an owner key file here.",
        HandleError::NotAHandle
    )
}

/// The long help of the join command.
fn join_long_about() -> String {
    format!(
        "Join a network from an invitation string.\n\nReads: the invitation argument.\nProduces: the network configuration file, readable by you alone, with the hosts the invitation names; on stderr how to serve the network, where a session started without a name serves another.\nRefuses: text that does not start with `{INVITATION_PREFIX}` followed by lowercase hexadecimal; an invitation naming no host; an invitation whose owner or a host node id is not an Ed25519 public key; a network that already has a configuration file here."
    )
}

/// The long help of the add-host command.
fn add_host_long_about() -> String {
    format!(
        "Add a host to the hosts of a network already configured here.\n\nReads: the network configuration file and the host address line argument.\nProduces: the configuration file rewritten with the host added as configured by you; a host the file already names takes the relay of the line; on stderr, for such a host and for the network's first, what the running sessions of the network need.\nRefuses: a line that does not start with `{HOST_LINE_PREFIX}` followed by lowercase hexadecimal; a node id that is not an Ed25519 public key; a network with no configuration file here; a relay that is not {}.",
        AcceptedValue::RelayUrl
    )
}

const SHOW_INVITATION_LONG_ABOUT: &str = "Print the invitation string of a network configured here.\n\nReads: the network configuration file.\nProduces: one invitation string on stdout.\nRefuses: a network with no configuration file here; a network whose configuration names no host.";

/// The long help of the show-owner-key command.
fn show_owner_key_long_about() -> String {
    format!(
        "Print the owner key of a network as one line.\n\nReads: the owner key file of the network.\nProduces: one line on stdout, `{OWNER_LINE_PREFIX}` and 64 lowercase hexadecimal characters; on stderr what it is.\nWhoever reads the line can add a relay to the network, so it belongs where passwords are kept. `network prepare-host` takes it from {OWNER_KEY_VARIABLE} where no owner key file stands.\nRefuses: a network with no owner key file here."
    )
}

/// The long help of the certify command.
fn certify_long_about() -> String {
    format!(
        "Sign a host's node id with the owner key of a network.\n\nReads: the owner key file of the network and the host address line argument.\nProduces: the host certificate, {HOST_CERTIFICATE_HEX_CHARS} lowercase hexadecimal characters, on stdout.\nRefuses: a network with no owner key file on this machine; a line that does not start with `{HOST_LINE_PREFIX}` followed by lowercase hexadecimal; a node id that is not an Ed25519 public key."
    )
}

/// What the help says of the host address line a command takes.
fn host_line_help() -> String {
    format!("The line starting with `{HOST_LINE_PREFIX}` that the host prints")
}

/// What serves in place of an invitation that another version of estafette printed.
const OR_AN_INVITATION_OF_THIS_VERSION: &str = "or an invitation that this one prints";

/// Parses the invitation given to `network join`, telling of one of another version that an invitation of this version serves too.
fn parse_invitation_to_join_by(text: &str) -> Result<Invitation, String> {
    parse_invitation(text).map_err(|refusal| {
        if refusal == InviteError::OfAnotherVersion {
            format!("{refusal}, {OR_AN_INVITATION_OF_THIS_VERSION}")
        } else {
            refusal.to_string()
        }
    })
}

/// What the help says of the invitation that `network join` takes.
fn invitation_to_join_by_help(program: Program) -> String {
    format!("The line that `{program} network show-invitation` prints")
}

/// The `network` command with the help of each of its commands in the words of the program.
#[must_use]
pub fn helped_by(program: Program, network_command: clap::Command) -> clap::Command {
    network_command
        .mut_subcommand("join", |join| {
            join.mut_arg("invitation", |invitation| {
                invitation.help(invitation_to_join_by_help(program))
            })
        })
        .mut_subcommand("prepare-host", |prepare_host| {
            prepare_host.long_about(prepare_host_long_about(program))
        })
}

/// The command that makes a new host of the network, as it is typed.
fn prepare_host_command(program: Program, network: &str) -> String {
    program.network_command(&format!("prepare-host {network} '<domain>'"))
}

/// The network commands of the operator command line.
#[derive(Debug, Clone, Subcommand)]
pub enum NetworkCommand {
    #[command(about = CREATE_ABOUT, long_about = create_long_about())]
    Create {
        /// The name of the network to make, such as `local`
        network: Handle,
    },
    #[command(about = JOIN_ABOUT, long_about = join_long_about())]
    Join {
        #[arg(help = invitation_to_join_by_help(Program::Estafette), value_parser = parse_invitation_to_join_by)]
        invitation: Invitation,
    },
    #[command(about = ADD_HOST_ABOUT, long_about = add_host_long_about())]
    AddHost {
        #[arg(help = NETWORK_HELP)]
        network: Handle,
        #[arg(help = host_line_help(), value_parser = parse_host_line)]
        host_line: HostAddr,
    },
    #[command(about = SHOW_INVITATION_ABOUT, long_about = SHOW_INVITATION_LONG_ABOUT)]
    ShowInvitation {
        #[arg(help = NETWORK_HELP)]
        network: Handle,
    },
    #[command(about = SHOW_OWNER_KEY_ABOUT, long_about = show_owner_key_long_about())]
    ShowOwnerKey {
        #[arg(help = NETWORK_HELP)]
        network: Handle,
    },
    #[command(about = PREPARE_HOST_ABOUT, long_about = prepare_host_long_about(Program::Estafette))]
    PrepareHost {
        #[arg(help = NETWORK_HELP)]
        network: Handle,
        /// The domain name members will reach the new host at, such as `relay.example.com`
        #[arg(value_parser = parse_new_host_domain)]
        domain: RelayDomain,
    },
    #[command(about = CERTIFY_ABOUT, long_about = certify_long_about())]
    Certify {
        #[arg(help = NETWORK_HELP)]
        network: Handle,
        #[arg(help = host_line_help(), value_parser = parse_host_line)]
        host_line: HostAddr,
    },
}

/// The file operations of the network commands, supplied by the composition root.
pub trait NetworkFilesystem: DirectoryFilesystem + StandingNetworkFiles {
    /// Writes the contents whole to a new file readable by its owner alone, through a temporary file beside it linked into place, refusing a path that exists.
    ///
    /// # Errors
    ///
    /// Fails with `AlreadyExists` when the path exists, with the operating system's error when the file cannot be written or linked, and with a `LeftBehind` error naming the temporary file when its removal fails too.
    fn create_new_owner_only_file(&self, path: &Path, contents: &str) -> io::Result<()>;

    /// Removes a file.
    ///
    /// # Errors
    ///
    /// Fails with the operating system's error when the file cannot be removed.
    fn remove_file(&self, path: &Path) -> io::Result<()>;
}

impl NetworkFilesystem for OperatingSystemFilesystem {
    /// Writes the new file atomically with the owner-only mode, removing the temporary file with `fs::remove_file`.
    fn create_new_owner_only_file(&self, path: &Path, contents: &str) -> io::Result<()> {
        write_new_file_atomically(path, contents, OWNER_ONLY_FILE_MODE, |temporary| {
            fs::remove_file(temporary)
        })
    }

    /// Removes the file with `fs::remove_file`.
    fn remove_file(&self, path: &Path) -> io::Result<()> {
        fs::remove_file(path)
    }
}

/// Reads and validates the network configuration at `path` through the filesystem.
///
/// # Errors
///
/// Returns a `ConfigError` when the file cannot be read or is not a valid network configuration.
pub(crate) fn read_network_config(
    filesystem: &impl NetworkFilesystem,
    path: &Path,
) -> Result<NetworkConfig, ConfigError> {
    NetworkConfig::from_read(path, filesystem.read_text(path))
}

/// Writes the configuration whole, without the learned hosts that expired, as the file of a network that has none here.
///
/// # Errors
///
/// Returns [`NetworkToServeError`] where a file of the network stands, or where one cannot be made.
pub fn write_first_file_of_network(
    network: &Handle,
    config: &NetworkConfig,
    config_file: &Path,
    now_unix_seconds: u64,
    filesystem: &impl NetworkFilesystem,
) -> Result<(), NetworkToServeError> {
    let kept = NetworkConfig {
        hosts: config.hosts_merged_into(config, now_unix_seconds),
        ..config.clone()
    };
    Ok(write_new_network_file(
        network,
        &kept,
        config_file,
        filesystem,
    )?)
}

/// Which file of a network of that name stands in the way.
#[derive(Debug)]
pub(super) enum StandingFile {
    Configuration(PathBuf),
    OwnerKeyAlone(PathBuf),
}

/// Why a network command failed, printed as its message alone.
#[derive(Debug)]
pub(super) enum Failure {
    Directories(DirectoriesError),
    ClockBeforeUnixEpoch,
    Config(ConfigError),
    Io {
        path: PathBuf,
        source: io::Error,
    },
    Output(io::Error),
    NetworkAlreadyExists {
        network: Handle,
        standing: StandingFile,
        left_behind: Option<LeftBehind>,
    },
    NetworkNotConfigured {
        network: Handle,
    },
    NetworkHasNoHost {
        network: Handle,
    },
    RelayAlreadyNamed {
        network: Handle,
        domain: RelayDomain,
    },
    AnotherHostStands(AnotherHostStands),
    SetupLineNotWritten {
        source: io::Error,
        kept: Option<KeptHost>,
    },
    SetupLineNotWrittenBesideNoOwnFile {
        source: io::Error,
        relay: RelayUrl,
        refusal: ConfigError,
    },
    InvitationNetworkName(HandleError),
    HostNodeIdNotAKey,
    InvitationOwnerNotAKey,
    NoOwnerKey {
        network: Handle,
    },
    OwnerKeyOfAnotherNetwork {
        network: Handle,
        origin: String,
    },
    Handed(HandedRefused),
    OwnerKeyUnreadable {
        path: PathBuf,
        source: KeyError,
    },
    StoredKey {
        field: &'static str,
        source: KeyError,
    },
    Invitation(InviteError),
    OwnerKeyLeftBehind {
        path: PathBuf,
        source: io::Error,
        failed_write: Box<Self>,
    },
}

/// How the files of a network in the directory are moved away, which ends the network there.
pub(super) fn giving_a_network_up(network: &Handle, directory: &Path) -> String {
    format!(
        "end its sessions, and its host if one runs here, and move {}, and {} if it is there, out of `{}`. Keep the owner key: without it that network never gets another host",
        network_config_file_name(network),
        owner_key_file_name(network),
        directory.display()
    )
}

/// Writes which file of the network stands in the way, the network's own or its owner key alone, and what to do with it.
fn write_what_stands_here(
    formatter: &mut fmt::Formatter<'_>,
    network: &Handle,
    standing: &StandingFile,
) -> fmt::Result {
    let network_name = network.as_str();
    match standing {
        StandingFile::Configuration(config_file) => write!(
            formatter,
            "network {network_name} is here already and was left unchanged. Use it, or {}",
            giving_a_network_up(network, config_file.parent().unwrap_or(config_file))
        ),
        StandingFile::OwnerKeyAlone(owner_key_file) => write!(
            formatter,
            "network {network_name} has no file here, only its owner key, which was left unchanged. Put {} back beside it in `{}`, or move {} out of there and run this again. Keep the key: without it that network never gets another host",
            network_config_file_name(network),
            owner_key_file.parent().unwrap_or(owner_key_file).display(),
            owner_key_file_name(network)
        ),
    }
}

impl Failure {
    /// The refusal of the keeper, with what a person does to end it where a directory is in the way.
    fn with_its_act(&self, filesystem: &impl FileTextReader) -> String {
        let told = self.told_by(Program::Keeper);
        if let Self::Io { path, source } = self {
            told_with_its_act(&told, path, source, filesystem)
        } else {
            told.to_string()
        }
    }
}

impl ToldByAProgram for Failure {
    fn tell(&self, program: Program, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Directories(source) => write!(formatter, "{source}"),
            Self::ClockBeforeUnixEpoch => formatter.write_str(CLOCK_BEFORE_UNIX_EPOCH),
            Self::Config(source) => source.tell(program, formatter),
            Self::Io { path, source } => write!(formatter, "{}: {source}", path.display()),
            Self::Output(source) => write!(formatter, "cannot write the result: {source}"),
            Self::NetworkAlreadyExists {
                network,
                standing,
                left_behind,
            } => {
                write_what_stands_here(formatter, network, standing)?;
                left_behind.as_ref().map_or(Ok(()), |left| {
                    write!(
                        formatter,
                        "{REFUSAL_AND_LEFT_BEHIND_JOINER}{}",
                        left.sentence()
                    )
                })
            }
            Self::NetworkNotConfigured { network } => {
                write_no_network_here(program, formatter, network.as_str())
            }
            Self::NetworkHasNoHost { network } => write_no_host(program, formatter, network),
            Self::RelayAlreadyNamed { network, domain } => {
                write_relay_already_named(program, formatter, network, domain)
            }
            Self::AnotherHostStands(standing) => write!(formatter, "{standing}"),
            Self::SetupLineNotWritten { source, kept } => {
                write_setup_line_not_written(program, formatter, source, kept.as_ref())
            }
            Self::SetupLineNotWrittenBesideNoOwnFile {
                source,
                relay,
                refusal,
            } => write!(
                formatter,
                "cannot write the setup line: {source}; {}, so nothing was changed there; a file moved away still names the host with the relay {relay}: remove that entry before you put the file back",
                refusal.told_by(program)
            ),
            Self::InvitationNetworkName(source) => {
                write!(
                    formatter,
                    "the invitation's network name is not usable: {source}"
                )
            }
            Self::HostNodeIdNotAKey => {
                write!(formatter, "the host's node id is not an Ed25519 public key")
            }
            Self::InvitationOwnerNotAKey => write!(
                formatter,
                "the invitation's owner is not an Ed25519 public key"
            ),
            Self::NoOwnerKey { network } => write!(
                formatter,
                "network {network} has no owner key here: run this where the network was made, or where a backup of {owner_key_file} stands beside the network's file. To make a new host without that file, {prepare_it} also takes the owner key from {OWNER_KEY_VARIABLE}, and the network from its invitation in {INVITATION_VARIABLE}",
                network = network.as_str(),
                owner_key_file = owner_key_file_name(network),
                prepare_it = prepare_host_command(program, network.as_str())
            ),
            Self::Handed(refusal) => refusal.tell(program, formatter),
            Self::OwnerKeyOfAnotherNetwork { network, origin } => write!(
                formatter,
                "{}: this owner key is not the one network {} names, so no session would accept a host it certifies, and nothing was written: prepare the host where the network was made",
                origin,
                network.as_str()
            ),
            Self::OwnerKeyUnreadable { path, source } => {
                write!(
                    formatter,
                    "{}: the owner key is not usable: {source}",
                    path.display()
                )
            }
            Self::StoredKey { field, source } => {
                write!(
                    formatter,
                    "the configuration's {field} is not usable: {source}"
                )
            }
            Self::Invitation(source) => write!(formatter, "{source}"),
            Self::OwnerKeyLeftBehind {
                path,
                source,
                failed_write,
            } => write!(
                formatter,
                "{}; {} was left behind and blocks the next create: {source}",
                failed_write.told_by(program),
                path.display()
            ),
        }
    }
}

/// Writes that the network names no host and so has no invitation, and every way to one.
fn write_no_host(
    program: Program,
    formatter: &mut fmt::Formatter<'_>,
    network: &Handle,
) -> fmt::Result {
    write!(
        formatter,
        "network {network} names no host here, so it has no invitation. If a host of this same network runs already, add it with `{}`, the line that host printed at its start. If your host belongs to another network of this name, as one made on another machine does, join that one with {}. Else set one up: it begins with {}, {}",
        add_host_command(program, network),
        program.join_network_command(),
        prepare_host_command(program, network.as_str()),
        as_the_guide_shows(),
        network = network.as_str()
    )
}

/// What a host that starts from its own files needs beside them, as a sentence without its period.
pub(super) fn needing_the_network_too(program: Program) -> String {
    format!(
        "Those are its key and its certificate, so where no file of the network stands beside them, first join the network there with {}",
        program.join_network_command()
    )
}

/// Writes that a host of the domain stands in the network's file, and from what that host starts.
fn write_relay_already_named(
    program: Program,
    formatter: &mut fmt::Formatter<'_>,
    network: &Handle,
    domain: &RelayDomain,
) -> fmt::Result {
    let started_by = match program {
        Program::Estafette => format!(
            ": {}",
            start_from_the_hosts_files(network.as_str(), domain.name())
        ),
        Program::Keeper => format!(", {}", as_the_guide_shows()),
    };
    write!(
        formatter,
        "network {network} already names a host with the relay {relay}, and two hosts of one domain would take each other's members. That host starts from its setup line or, where it has run, from its own files{started_by}. {needing_the_network}. With neither line nor files, prepare a host of another domain",
        network = network.as_str(),
        relay = domain.url(),
        needing_the_network = needing_the_network_too(program)
    )
}

/// Says why the setup line was not written and whether the network's file still holds the host.
fn write_setup_line_not_written(
    program: Program,
    formatter: &mut fmt::Formatter<'_>,
    source: &io::Error,
    kept: Option<&KeptHost>,
) -> fmt::Result {
    match kept {
        None => write!(
            formatter,
            "cannot write the setup line: {source}; the host was not kept in the network's file, so run this again once its output can be written"
        ),
        Some(KeptHost {
            relay,
            config_file,
            refusal,
        }) => write!(
            formatter,
            "cannot write the setup line: {source}; the host with the relay {relay} still stands in {}, its key lost, because the file could not be rewritten: {refusal}; remove its entry from the file",
            config_file.display(),
            refusal = refusal.told_by(program)
        ),
    }
}

/// A network command that could not run, stated for whoever ran it.
#[derive(Debug)]
pub struct NetworkCommandError(pub(super) Failure);

impl ToldByAProgram for NetworkCommandError {
    fn tell(&self, program: Program, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.tell(program, formatter)
    }
}

impl NetworkCommandError {
    /// How a process ends that this stops: as every command ends that refuses the same handed value, else as a failure.
    #[must_use]
    pub const fn exit_status(&self) -> ExitStatus {
        if let Failure::Handed(refusal) = &self.0 {
            refusal.exit_status()
        } else {
            ExitStatus::Failure
        }
    }
}

impl From<ConfigError> for Failure {
    fn from(source: ConfigError) -> Self {
        Self::Config(source)
    }
}

/// What a refusal names in place of a file where a network is printed.
const THE_NEW_NETWORK: &str = "the new network";

/// What a program hands a typed network command of the machine it runs on.
pub struct MachineAtHand<'machine, Filesystem, FillFromSecureSource> {
    pub directories: &'machine Directories,
    pub filesystem: &'machine Filesystem,
    pub fill_from_secure_source: FillFromSecureSource,
    pub now: SystemTime,
}

/// The directories that a typed network command works in, as the environment names them, made where they are missing.
///
/// # Errors
///
/// Returns [`NetworkCommandError`] naming the directory that cannot be resolved or made.
pub fn directories_of_typed(
    environment: impl Fn(Variable) -> Option<OsString>,
    filesystem: &impl DirectoryFilesystem,
) -> Result<Directories, NetworkCommandError> {
    Directories::establish(environment, filesystem, CardsDirectoryOverride::NotOffered)
        .map_err(|refused| NetworkCommandError(Failure::Directories(refused)))
}

/// Runs the network command as it was typed to the program, on the machine and with what the environment hands over, writing the result to `result` and the run record to `record`.
///
/// # Errors
///
/// Returns [`NetworkCommandError`] naming what the operator must change.
pub fn run_typed(
    command: &NetworkCommand,
    typed_to: Program,
    environment: impl Fn(Variable) -> Option<OsString>,
    machine: MachineAtHand<'_, impl NetworkFilesystem, impl FnMut(&mut [u8; KEY_LEN])>,
    result: &mut impl Write,
    record: &mut impl Write,
) -> Result<(), NetworkCommandError> {
    let now = machine
        .now
        .duration_since(UNIX_EPOCH)
        .map_err(|_before_epoch| NetworkCommandError(Failure::ClockBeforeUnixEpoch))?;
    run_command(
        command,
        &NetworkSources {
            typed_to,
            directories: machine.directories,
            handed: HandedValues::in_environment(&environment),
        },
        machine.filesystem,
        machine.fill_from_secure_source,
        now.as_secs(),
        result,
        record,
    )
    .map_err(NetworkCommandError)
}

/// A command that serves one network, by its name on the command line or by the invitation in its environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServingCommand {
    Mcp,
    Doctor,
    ShowPeers,
    TestSend,
}

impl ServingCommand {
    /// The name the command line parses the command by.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Mcp => "mcp",
            Self::Doctor => "doctor",
            Self::ShowPeers => "show-peers",
            Self::TestSend => "test-send",
        }
    }

    /// What the command does where it was told of no network and none stands here.
    const fn where_none_stands(self) -> WhereNoneStands {
        match self {
            Self::Mcp => WhereNoneStands::MakeOne,
            Self::Doctor => WhereNoneStands::SayNoneIsHere,
            Self::ShowPeers | Self::TestSend => WhereNoneStands::End,
        }
    }
}

/// What a command that was told of no network does where none stands here.
enum WhereNoneStands {
    /// It makes the network `local` and serves it.
    MakeOne,
    /// It says that none is here yet and that the first session makes the network `local`.
    SayNoneIsHere,
    /// It ends and says how to make or join one.
    End,
}

/// What a command was told of the network it is to serve: the name on its command line and the invitation in its environment.
pub struct NetworkAsked {
    pub command: ServingCommand,
    pub named: Option<Handle>,
    pub handed: Option<HandedInvitation>,
}

/// The network a command serves, with its configuration where the network's file could not be written or another program held it.
#[derive(Debug)]
pub struct NetworkToServe {
    network: Handle,
    held_in_memory: Option<InMemory>,
}

/// The configuration that this process alone holds, and what of it the network's file lacks.
#[derive(Debug, Clone)]
struct InMemory {
    lacking: HeldInMemory,
    config: NetworkConfig,
}

impl NetworkToServe {
    /// The network whose file on this disk is its configuration.
    pub(crate) const fn configured_here(network: Handle) -> Self {
        Self {
            network,
            held_in_memory: None,
        }
    }

    /// The network whose configuration this process alone holds.
    const fn held_in_memory(network: Handle, lacking: HeldInMemory, config: NetworkConfig) -> Self {
        Self {
            network,
            held_in_memory: Some(InMemory { lacking, config }),
        }
    }

    /// The network's name.
    #[must_use]
    pub const fn network(&self) -> &Handle {
        &self.network
    }

    /// Whether this process alone holds the network's configuration.
    pub(crate) const fn is_held_in_memory(&self) -> bool {
        self.held_in_memory.is_some()
    }

    /// Whether a file of the network stands here, though it may lack hosts that this process holds in memory.
    #[must_use]
    pub const fn has_a_file_here(&self) -> bool {
        match &self.held_in_memory {
            Some(InMemory {
                lacking: HeldInMemory::Network,
                ..
            }) => false,
            Some(InMemory {
                lacking: HeldInMemory::AddedHosts | HeldInMemory::AddedHostsOfAHeldFile,
                ..
            })
            | None => true,
        }
    }

    /// The file that keeps the network's configuration, none where this process alone holds it.
    fn config_file(&self, directories: &Directories) -> Option<PathBuf> {
        (!self.is_held_in_memory()).then(|| directories.network_config_file(&self.network))
    }

    /// The network as a session starts from it, whether a file keeps it or this process alone.
    ///
    /// # Errors
    ///
    /// Returns a `ConfigError` when the file cannot be read or is not a valid network configuration.
    pub fn session_network(
        &self,
        directories: &Directories,
        filesystem: &impl FileTextReader,
    ) -> Result<SessionNetwork, ConfigError> {
        Ok(SessionNetwork {
            config: self.configuration(directories, filesystem)?,
            keeping: self
                .config_file(directories)
                .map_or(NetworkKeeping::InThisProcessAlone, NetworkKeeping::InFile),
        })
    }

    /// The network's configuration, read from its file unless this process alone holds it.
    ///
    /// # Errors
    ///
    /// Returns a `ConfigError` when the file cannot be read or is not a valid network configuration.
    pub(crate) fn configuration(
        &self,
        directories: &Directories,
        filesystem: &impl FileTextReader,
    ) -> Result<NetworkConfig, ConfigError> {
        self.held_in_memory.clone().map_or_else(
            || {
                let config_file = directories.network_config_file(&self.network);
                NetworkConfig::from_read(&config_file, filesystem.read_text(&config_file))
            },
            |held| Ok(held.config),
        )
    }
}

/// How a session started without a name comes to serve a network among several of which none is `local`.
#[derive(Debug)]
pub enum WayWithoutAName {
    /// By the invitation of this network, which has one.
    InvitationTo(Handle),
    /// By a new network `local`, since none here has an invitation.
    NewLocalNetwork,
}

impl WayWithoutAName {
    /// The way open here: the invitation of the first network that has one, else a new network.
    fn among(
        networks: &[Handle],
        directories: &Directories,
        filesystem: &impl FileTextReader,
    ) -> Self {
        networks
            .iter()
            .find(|network| has_an_invitation(network, directories, filesystem))
            .map_or(Self::NewLocalNetwork, |network| {
                Self::InvitationTo(network.clone())
            })
    }
}

impl ToldByAProgram for WayWithoutAName {
    fn tell(&self, program: Program, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvitationTo(network) => {
                formatter.write_str(&served_by_its_invitation(program, network))
            }
            Self::NewLocalNetwork => write!(
                formatter,
                "A session started without a name serves `{LOCAL_NETWORK}` once you make it with {}; {GUIDE_ADDRESS}{GUIDE_SECTION_ON_SEVERAL_NETWORKS} shows how to have it serve another",
                program.create_network_command(LOCAL_NETWORK)
            ),
        }
    }
}

/// Whether `show-invitation` prints an invitation of the network.
fn has_an_invitation(
    network: &Handle,
    directories: &Directories,
    filesystem: &impl FileTextReader,
) -> bool {
    let config_file = directories.network_config_file(network);
    NetworkConfig::from_read(&config_file, filesystem.read_text(&config_file))
        .is_ok_and(|config| invitation_line(network, &config, &config_file).is_ok())
}

/// What has a session started without a name serve the network, which has an invitation, whichever it serves otherwise.
fn served_by_its_invitation(program: Program, network: &Handle) -> String {
    format!(
        "Where the environment of a session started without a name holds the invitation, it serves {network}: `export {INVITATION_VARIABLE}=\"$({program} network show-invitation {network})\"` puts it there for a session started from the same shell; {GUIDE_ADDRESS}{GUIDE_SECTION_ON_SEVERAL_NETWORKS} shows how to set that",
        network = network.as_str()
    )
}

/// A command that several networks leave in need of a name, with what it alone has to say.
#[derive(Debug)]
pub enum NamelessCommand {
    /// `mcp`, which a plugin starts without a name.
    Mcp(WayWithoutAName),
    Doctor,
    ShowPeers,
    TestSend,
}

impl NamelessCommand {
    /// The command as the command line knows it.
    const fn typed(&self) -> ServingCommand {
        match self {
            Self::Mcp(_) => ServingCommand::Mcp,
            Self::Doctor => ServingCommand::Doctor,
            Self::ShowPeers => ServingCommand::ShowPeers,
            Self::TestSend => ServingCommand::TestSend,
        }
    }
}

/// Why the network of a command could not be settled.
#[derive(Debug)]
pub enum NetworkToServeError {
    /// The command names no network, and the machine has several and none of the default name.
    NameNeeded {
        command: NamelessCommand,
        first: Handle,
        others: Vec<Handle>,
    },
    /// The command names no network, and none stands here for it to look into.
    NoneStands,
    /// The invitation handed over is not taken.
    Invitation(InvitationRefused),
    /// The keeper gives no network.
    Keeper(KeeperRefusal),
    /// The machine's networks could not be read, or the network's file not written.
    Failed(NetworkCommandError),
}

impl NetworkToServeError {
    /// How a process ends that this stops: as a usage error when what it was told of the network is at fault.
    #[must_use]
    pub const fn exit_status(&self) -> ExitStatus {
        match self {
            Self::NameNeeded { .. } | Self::NoneStands => ExitStatus::UsageError,
            Self::Invitation(refusal) => refusal.exit_status(),
            Self::Keeper(_) => ExitStatus::Failure,
            Self::Failed(source) => source.exit_status(),
        }
    }
}

impl NetworkToServeError {
    /// The refusal of the keeper to a session, with what a person does to end it.
    #[must_use]
    pub fn with_its_act(&self, filesystem: &impl FileTextReader) -> String {
        match self {
            Self::NameNeeded { first, others, .. } => format!(
                "several networks are kept and none is named `{LOCAL_NETWORK}`: {}; start this server with {} set to the name of one of them",
                names_of(std::iter::once(first).chain(others)),
                Variable::Network
            ),
            Self::Failed(NetworkCommandError(failure)) => failure.with_its_act(filesystem),
            Self::NoneStands | Self::Invitation(_) | Self::Keeper(_) => {
                self.told_by(Program::Keeper).to_string()
            }
        }
    }
}

impl ToldByAProgram for NetworkToServeError {
    fn tell(&self, program: Program, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NameNeeded {
                command,
                first,
                others,
            } => {
                let names = names_of(std::iter::once(first).chain(others));
                match program {
                    Program::Estafette => {
                        write_name_needed(program, formatter, &names, command, first)
                    }
                    Program::Keeper => write!(
                        formatter,
                        "There are several networks here and none is named `{LOCAL_NETWORK}`: {names}. Set {} to the name of the one to work on.",
                        Variable::Network
                    ),
                }
            }
            Self::NoneStands => write!(
                formatter,
                "there is no network here: {} makes one, {} joins one",
                program.create_network_command(LOCAL_NETWORK),
                program.join_network_command()
            ),
            Self::Invitation(refusal) => refusal.tell(program, formatter),
            Self::Keeper(refusal) => write!(formatter, "{refusal}"),
            Self::Failed(source) => source.tell(program, formatter),
        }
    }
}

/// Writes that the command needs the name of one of the networks, with the call of it on the first.
fn write_name_needed(
    program: Program,
    formatter: &mut fmt::Formatter<'_>,
    names: &str,
    command: &NamelessCommand,
    first: &Handle,
) -> fmt::Result {
    write!(
        formatter,
        "there are several networks here and none is named {LOCAL_NETWORK}: {names}; name one, as in `{program} {} {}`",
        command.typed().name(),
        first.as_str()
    )?;
    match command {
        NamelessCommand::Mcp(way) => write!(formatter, ". {}", way.told_by(program)),
        NamelessCommand::Doctor | NamelessCommand::ShowPeers | NamelessCommand::TestSend => Ok(()),
    }
}

/// The names of the networks in their order, as a message lists them.
pub(super) fn names_of<'network>(networks: impl IntoIterator<Item = &'network Handle>) -> String {
    let names: Vec<&str> = networks.into_iter().map(Handle::as_str).collect();
    names.join(", ")
}

impl From<Failure> for NetworkToServeError {
    fn from(source: Failure) -> Self {
        Self::Failed(NetworkCommandError(source))
    }
}

impl From<InvitationRefused> for NetworkToServeError {
    fn from(refusal: InvitationRefused) -> Self {
        Self::Invitation(refusal)
    }
}

/// The network a command is to serve, settled before the command makes one.
#[derive(Debug)]
pub enum SettledNetwork {
    /// The one named or handed over, or one the machine has.
    Existing(NetworkToServe),
    /// The one a session makes on a machine that has none.
    New(Handle),
}

impl SettledNetwork {
    /// The name of the network, whether it stands or is to be made.
    #[must_use]
    pub const fn network(&self) -> &Handle {
        match self {
            Self::Existing(standing) => standing.network(),
            Self::New(network) => network,
        }
    }

    /// The network whose file stands on this disk.
    const fn standing(network: Handle) -> Self {
        Self::Existing(NetworkToServe::configured_here(network))
    }

    /// The network once the machine has it, a new one made and its making recorded.
    ///
    /// # Errors
    ///
    /// Returns [`NetworkToServeError`] when the new network could not be made.
    pub fn made_where_new(
        self,
        directories: &Directories,
        filesystem: &impl NetworkFilesystem,
        fill_from_secure_source: impl FnMut(&mut [u8; KEY_LEN]),
        record: &dyn Fn(Event),
    ) -> Result<NetworkToServe, NetworkToServeError> {
        match self {
            Self::Existing(network) => Ok(network),
            Self::New(network) => {
                create_network_unless_another_session_does(
                    &network,
                    directories,
                    filesystem,
                    fill_from_secure_source,
                    record,
                )?;
                Ok(NetworkToServe::configured_here(network))
            }
        }
    }
}

/// The network a command is to serve: the one of the invitation handed to it, joined here, else the one named, else the one this machine leaves a command that names none.
///
/// # Errors
///
/// Returns [`NetworkToServeError`] naming what the operator must change, among it a name the machine's several networks leave needed.
pub fn network_to_serve(
    asked: NetworkAsked,
    directories: &Directories,
    filesystem: &(impl NetworkFilesystem + CardRegistryReader),
    record: &dyn Fn(Event),
) -> Result<SettledNetwork, NetworkToServeError> {
    let NetworkAsked {
        command,
        named,
        handed,
    } = asked;
    if let Some(handed) = handed {
        return handed_invitation::network_of_invitation(
            &handed,
            named.as_ref(),
            directories,
            filesystem,
            record,
        )
        .map(SettledNetwork::Existing);
    }
    named.map_or_else(
        || network_of_this_machine(command, directories, filesystem),
        |network| Ok(SettledNetwork::standing(network)),
    )
}

/// The network of a command that was told none: `local` where the machine has it, else the machine's only network, else a new one named `local` for a command that makes one or says that a session does.
fn network_of_this_machine(
    command: ServingCommand,
    directories: &Directories,
    filesystem: &impl CardRegistryReader,
) -> Result<SettledNetwork, NetworkToServeError> {
    let local = Handle::local_network();
    let configured = configured_networks(directories, filesystem)?;
    match configured.as_slice() {
        [only] => Ok(SettledNetwork::standing(only.clone())),
        several if several.contains(&local) => Ok(SettledNetwork::standing(local)),
        [first, others @ ..] => Err(NetworkToServeError::NameNeeded {
            command: match command {
                ServingCommand::Mcp => NamelessCommand::Mcp(WayWithoutAName::among(
                    &configured,
                    directories,
                    filesystem,
                )),
                ServingCommand::Doctor => NamelessCommand::Doctor,
                ServingCommand::ShowPeers => NamelessCommand::ShowPeers,
                ServingCommand::TestSend => NamelessCommand::TestSend,
            },
            first: first.clone(),
            others: others.to_vec(),
        }),
        [] => match command.where_none_stands() {
            WhereNoneStands::End => Err(NetworkToServeError::NoneStands),
            WhereNoneStands::MakeOne | WhereNoneStands::SayNoneIsHere => {
                Ok(SettledNetwork::New(local))
            }
        },
    }
}

/// Creates the network and records it, leaving the one another session made in the same moment, and completing one whose maker left only its owner key.
fn create_network_unless_another_session_does(
    network: &Handle,
    directories: &Directories,
    filesystem: &impl NetworkFilesystem,
    mut fill_from_secure_source: impl FnMut(&mut [u8; KEY_LEN]),
    record: &dyn Fn(Event),
) -> Result<(), Failure> {
    let config_file = directories.network_config_file(network);
    create_parent_directory(filesystem, &config_file)?;
    let owner = new_or_left_owner_key(
        network,
        directories,
        filesystem,
        &mut fill_from_secure_source,
    )?;
    match write_new_network_config(
        network,
        owner.secret(),
        &config_file,
        filesystem,
        fill_from_secure_source,
    ) {
        Ok(()) => {
            record(network_created(network));
            write_owner_key(network, owner.secret(), directories, filesystem).map(drop)
        }
        Err(
            lost @ Failure::NetworkAlreadyExists {
                left_behind: None, ..
            },
        ) => match owner {
            SessionOwnerKey::Written(written)
                if names_owner(&config_file, &written, filesystem) == Some(false) =>
            {
                remove_owner_key(filesystem, &directories.owner_key_file(network), lost).map(drop)
            }
            SessionOwnerKey::Written(_) | SessionOwnerKey::Found(_) => Ok(()),
        },
        Err(failure) => Err(failure),
    }
}

/// The owner key a session makes a network with.
enum SessionOwnerKey {
    /// The session wrote it to the owner key file.
    Written(SecretKey),
    /// The owner key file already held it.
    Found(SecretKey),
}

impl SessionOwnerKey {
    /// The key itself.
    const fn secret(&self) -> &SecretKey {
        match self {
            Self::Written(secret) | Self::Found(secret) => secret,
        }
    }
}

/// A fresh owner key written to the network's owner key file, or the key that file already holds.
fn new_or_left_owner_key(
    network: &Handle,
    directories: &Directories,
    filesystem: &impl NetworkFilesystem,
    fill_from_secure_source: impl FnMut(&mut [u8; KEY_LEN]),
) -> Result<SessionOwnerKey, Failure> {
    let owner = generate_secret_key(fill_from_secure_source);
    match write_owner_key(network, &owner, directories, filesystem)? {
        OwnerKeyWrite::Written => Ok(SessionOwnerKey::Written(owner)),
        OwnerKeyWrite::AlreadyThere => {
            owner_key(network, directories, filesystem).map(SessionOwnerKey::Found)
        }
    }
}

/// Every network with a configuration file, in name order, none when their directory does not exist.
pub(super) fn configured_networks(
    directories: &Directories,
    filesystem: &impl CardRegistryReader,
) -> Result<Vec<Handle>, Failure> {
    let networks_directory = directories.networks_directory();
    let entries = match filesystem.read_directory(&networks_directory) {
        Ok(entries) => entries,
        Err(source) if source.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(source) => return Err(io_failure(&networks_directory)(source)),
    };
    let mut networks: Vec<Handle> = entries
        .iter()
        .filter_map(|entry| network_configured_by(entry, directories))
        .collect();
    networks.sort_by(|first, second| first.as_str().cmp(second.as_str()));
    Ok(networks)
}

/// The network whose configuration file the path is, none for any other file.
fn network_configured_by(path: &Path, directories: &Directories) -> Option<Handle> {
    let network: Handle = path.file_stem()?.to_str()?.parse().ok()?;
    (directories.network_config_file(&network) == path).then_some(network)
}

/// The event that a network was created here.
fn network_created(network: &Handle) -> Event {
    ProcessEvent::NetworkCreated {
        network: network.clone(),
    }
    .into()
}

/// Runs one network command, writing its result to `result` and its run record to `record`.
fn run_command(
    command: &NetworkCommand,
    sources: &NetworkSources<'_>,
    filesystem: &impl NetworkFilesystem,
    fill_from_secure_source: impl FnMut(&mut [u8; KEY_LEN]),
    now_unix_seconds: u64,
    result: &mut impl Write,
    record: &mut impl Write,
) -> Result<(), Failure> {
    let directories = sources.directories;
    match command {
        NetworkCommand::Create { network } => {
            create_network(network, directories, filesystem, fill_from_secure_source)?;
            write_run_record(record, &network_created(network)).map_err(Failure::Output)
        }
        NetworkCommand::AddHost { network, host_line } => add_host(
            network,
            host_line,
            directories,
            filesystem,
            now_unix_seconds,
            record,
        ),
        NetworkCommand::ShowInvitation { network } => {
            show_invitation(network, directories, filesystem, result)
        }
        NetworkCommand::ShowOwnerKey { network } => {
            show_owner_key(network, directories, filesystem, result, record)
        }
        NetworkCommand::Certify { network, host_line } => {
            certify_host(network, host_line, directories, filesystem, result)
        }
        NetworkCommand::Join { invitation } => {
            join_network(invitation, sources, filesystem, record)
        }
        NetworkCommand::PrepareHost { network, domain } => {
            let (setup, added) = add_prepared_host(
                network,
                domain,
                sources,
                filesystem,
                fill_from_secure_source,
                now_unix_seconds,
            )?;
            let left_to_do = left_to_do_for(sources.typed_to, network, &setup, added.as_ref());
            write_setup_line(&setup, added, filesystem, result)?;
            record_prepared_host(sources.typed_to, network, domain, left_to_do, record)
        }
    }
}

/// Creates the owner key and the configuration of a new network, removing the owner key when the configuration cannot be written, unless a session completed the network with it.
fn create_network(
    network: &Handle,
    directories: &Directories,
    filesystem: &impl NetworkFilesystem,
    mut fill_from_secure_source: impl FnMut(&mut [u8; KEY_LEN]),
) -> Result<(), Failure> {
    let config_file = directories.network_config_file(network);
    let owner_key_file = directories.owner_key_file(network);
    refuse_existing_network(filesystem, network, &config_file)?;
    create_parent_directory(filesystem, &config_file)?;
    let owner = generate_secret_key(&mut fill_from_secure_source);
    match write_owner_key(network, &owner, directories, filesystem)? {
        OwnerKeyWrite::Written => {}
        OwnerKeyWrite::AlreadyThere => {
            return Err(Failure::NetworkAlreadyExists {
                network: network.clone(),
                standing: StandingFile::OwnerKeyAlone(owner_key_file),
                left_behind: None,
            });
        }
    }
    write_new_network_config(
        network,
        &owner,
        &config_file,
        filesystem,
        fill_from_secure_source,
    )
    .map_err(|failure| {
        if names_owner(&config_file, &owner, filesystem) == Some(true) {
            return failure;
        }
        let failure = remove_owner_key_after(filesystem, &owner_key_file, failure);
        if names_owner(&config_file, &owner, filesystem) == Some(true) {
            write_owner_key(network, &owner, directories, filesystem)
                .err()
                .unwrap_or(failure)
        } else {
            failure
        }
    })
}

/// What a write of the owner key met at the owner key file.
enum OwnerKeyWrite {
    /// No file stood there, and the key was written.
    Written,
    /// A file stood there, and it was left as it was.
    AlreadyThere,
}

/// Writes the owner key to the network's owner key file where none stands.
fn write_owner_key(
    network: &Handle,
    owner: &SecretKey,
    directories: &Directories,
    filesystem: &impl NetworkFilesystem,
) -> Result<OwnerKeyWrite, Failure> {
    match write_new_owner_only_file(
        filesystem,
        network,
        &directories.owner_key_file(network),
        StandingFile::OwnerKeyAlone,
        &render_secret_key(owner),
    ) {
        Ok(()) => Ok(OwnerKeyWrite::Written),
        Err(Failure::NetworkAlreadyExists {
            left_behind: None, ..
        }) => Ok(OwnerKeyWrite::AlreadyThere),
        Err(failure) => Err(failure),
    }
}

/// Whether the configuration file names the owner, none when the file cannot be read as a network's.
pub(super) fn names_owner(
    config_file: &Path,
    owner: &SecretKey,
    filesystem: &impl NetworkFilesystem,
) -> Option<bool> {
    read_network_config(filesystem, config_file)
        .ok()
        .map(|config| config.owner == render_public_key(&owner.public()))
}

/// Writes the configuration of a new network of the owner with a fresh secret and no host, whole, refusing a network that has one.
fn write_new_network_config(
    network: &Handle,
    owner: &SecretKey,
    config_file: &Path,
    filesystem: &impl NetworkFilesystem,
    fill_from_secure_source: impl FnMut(&mut [u8; KEY_LEN]),
) -> Result<(), Failure> {
    let text = new_network_text(&owner.public(), config_file, fill_from_secure_source)?;
    write_new_owner_only_file(
        filesystem,
        network,
        config_file,
        StandingFile::Configuration,
        &text,
    )
}

/// The text of the configuration of a new network of the owner with a fresh secret and no host, the path naming it where it is refused.
fn new_network_text(
    owner: &PublicKey,
    path: &Path,
    fill_from_secure_source: impl FnMut(&mut [u8; KEY_LEN]),
) -> Result<String, ConfigError> {
    NetworkConfig {
        secret: render_network_secret(&generate_network_secret(fill_from_secure_source)),
        owner: render_public_key(owner),
        hosts: Vec::new(),
    }
    .validated_text(path)
}

/// Prints the text of a new network that names no host to `result`, and lets the key of its owner go.
///
/// # Errors
///
/// Returns [`NetworkCommandError`] when the result cannot be written.
pub fn print_new_network(
    mut fill_from_secure_source: impl FnMut(&mut [u8; KEY_LEN]),
    result: &mut impl Write,
) -> Result<(), NetworkCommandError> {
    let owner = generate_secret_key(&mut fill_from_secure_source).public();
    new_network_text(&owner, Path::new(THE_NEW_NETWORK), fill_from_secure_source)
        .map_err(Failure::Config)
        .and_then(|text| {
            result
                .write_all(text.as_bytes())
                .and_then(|()| result.flush())
                .map_err(Failure::Output)
        })
        .map_err(NetworkCommandError)
}

/// Removes the owner key file after a failed configuration write, and fails with the write's failure, naming the file when it cannot be removed.
fn remove_owner_key_after(
    filesystem: &impl NetworkFilesystem,
    owner_key_file: &Path,
    failure: Failure,
) -> Failure {
    match remove_owner_key(filesystem, owner_key_file, failure) {
        Ok(failure) | Err(failure) => failure,
    }
}

/// Removes the owner key file that the failed write leaves no use for and gives that failure back, or names the file when it cannot be removed.
fn remove_owner_key(
    filesystem: &impl NetworkFilesystem,
    owner_key_file: &Path,
    failed_write: Failure,
) -> Result<Failure, Failure> {
    match filesystem.remove_file(owner_key_file) {
        Ok(()) => Ok(failed_write),
        Err(source) => Err(Failure::OwnerKeyLeftBehind {
            path: owner_key_file.to_owned(),
            source,
            failed_write: Box::new(failed_write),
        }),
    }
}

/// Refuses a configuration file that exists, as a network that already exists.
fn refuse_existing_network(
    filesystem: &impl NetworkFilesystem,
    network: &Handle,
    path: &Path,
) -> Result<(), Failure> {
    let exists = filesystem.path_exists(path).map_err(io_failure(path))?;
    if exists {
        Err(Failure::NetworkAlreadyExists {
            network: network.clone(),
            standing: StandingFile::Configuration(path.to_owned()),
            left_behind: None,
        })
    } else {
        Ok(())
    }
}

/// Creates the private directory that holds the file, none for a file with no parent.
pub(super) fn create_parent_directory(
    filesystem: &impl NetworkFilesystem,
    file: &Path,
) -> Result<(), Failure> {
    file.parent().map_or(Ok(()), |parent| {
        filesystem
            .create_private_directory(parent)
            .map_err(io_failure(parent))
    })
}

/// Writes a new owner-only file, an existing one being the standing file told, of a network that already exists.
fn write_new_owner_only_file(
    filesystem: &impl NetworkFilesystem,
    network: &Handle,
    path: &Path,
    standing: impl FnOnce(PathBuf) -> StandingFile,
    contents: &str,
) -> Result<(), Failure> {
    filesystem
        .create_new_owner_only_file(path, contents)
        .map_err(|source| {
            if source.kind() == io::ErrorKind::AlreadyExists {
                Failure::NetworkAlreadyExists {
                    network: network.clone(),
                    standing: standing(path.to_owned()),
                    left_behind: left_behind_of(source),
                }
            } else {
                io_failure(path)(source)
            }
        })
}

/// What a failed write left behind, when its error carries it.
pub(super) fn left_behind_of(source: io::Error) -> Option<LeftBehind> {
    source
        .into_inner()?
        .downcast::<LeftBehind>()
        .ok()
        .map(|left_behind| *left_behind)
}

/// Turns an I/O error into the failure naming the path.
pub(super) fn io_failure(path: &Path) -> impl FnOnce(io::Error) -> Failure {
    |source| Failure::Io {
        path: path.to_owned(),
        source,
    }
}

/// Writes the configuration of the invitation's network, refusing a network that already exists, and tells where a session without a name goes on serving `local`.
fn join_network(
    invitation: &Invitation,
    sources: &NetworkSources<'_>,
    filesystem: &impl NetworkFilesystem,
    record: &mut impl Write,
) -> Result<(), Failure> {
    let directories = sources.directories;
    let network = invited_network(invitation)?;
    let config_file = directories.network_config_file(&network);
    refuse_existing_network(filesystem, &network, &config_file)?;
    let invited = configuration_of_invitation(invitation)?;
    invited.validate(Path::new(THE_INVITATION))?;
    let is_local_served_without_a_name = sources.handed.invitation.is_none()
        && stands_beside_local(&network, directories, filesystem)?;
    write_new_network_file(&network, &invited, &config_file, filesystem)?;
    if is_local_served_without_a_name {
        write_joined_beside_local_line(sources.typed_to, record, &network)
    } else {
        Ok(())
    }
}

/// Whether the network is another than `local` and `local` is configured here, which a command without a name then serves.
fn stands_beside_local(
    network: &Handle,
    directories: &Directories,
    filesystem: &impl NetworkFilesystem,
) -> Result<bool, Failure> {
    let local = Handle::local_network();
    let local_config_file = directories.network_config_file(&local);
    Ok(*network != local
        && filesystem
            .path_exists(&local_config_file)
            .map_err(io_failure(&local_config_file))?)
}

/// Writes the line telling that a session without a name does not serve the joined network and how to serve it.
fn write_joined_beside_local_line(
    program: Program,
    record: &mut impl Write,
    network: &Handle,
) -> Result<(), Failure> {
    let an_example = match program {
        Program::Estafette => format!(
            ", as in `{program} {} {}`",
            ServingCommand::Mcp.name(),
            network.as_str()
        ),
        Program::Keeper => String::new(),
    };
    writeln!(
        record,
        "joined network {network}, but a session started without a name serves network {LOCAL_NETWORK}, which is here too. {}. Where you start the server yourself, name it{an_example}",
        served_by_its_invitation(program, network),
        network = network.as_str()
    )
    .map_err(Failure::Output)
}

/// The network the invitation names.
fn invited_network(invitation: &Invitation) -> Result<Handle, Failure> {
    invitation
        .network
        .parse()
        .map_err(Failure::InvitationNetworkName)
}

/// Writes the configuration whole as the file of a network that has none here, making the file's directory.
fn write_new_network_file(
    network: &Handle,
    config: &NetworkConfig,
    config_file: &Path,
    filesystem: &impl NetworkFilesystem,
) -> Result<(), Failure> {
    create_parent_directory(filesystem, config_file)?;
    let text = config.validated_text(config_file)?;
    write_new_owner_only_file(
        filesystem,
        network,
        config_file,
        StandingFile::Configuration,
        &text,
    )
}

/// The configuration the invitation's network has, refusing an owner or a host node id that is no key.
fn configuration_of_invitation(invitation: &Invitation) -> Result<NetworkConfig, Failure> {
    let owner = public_key_of(&invitation.owner).ok_or(Failure::InvitationOwnerNotAKey)?;
    let hosts = invitation
        .hosts
        .iter()
        .map(configured_host)
        .collect::<Result<_, _>>()?;
    Ok(NetworkConfig {
        secret: render_network_secret(&invitation.secret),
        owner: render_public_key(&owner),
        hosts,
    })
}

/// Adds the host as configured to the network's configuration and rewrites it, saying so when it is the network's first or a named host took another relay.
fn add_host(
    network: &Handle,
    host_line: &HostAddr,
    directories: &Directories,
    filesystem: &impl NetworkFilesystem,
    now_unix_seconds: u64,
    record: &mut impl Write,
) -> Result<(), Failure> {
    let (config_file, mut config) = load_configured_network(network, directories, filesystem)?;
    let added = configured_host(host_line)?;
    let is_first_host = config.hosts.is_empty();
    let change = config.add_host(added, now_unix_seconds);
    config.rewrite(
        filesystem,
        &config_file,
        now_unix_seconds,
        COMMAND_LOCK_WAIT,
    )?;
    match change {
        RelayChange::Replaced => write_relay_replaced_line(record, network, host_line),
        RelayChange::NotReplaced if is_first_host => write_first_host_line(record, network),
        RelayChange::NotReplaced => Ok(()),
    }
}

/// Writes the line telling that sessions which began while the network named no host do not reach its first one.
fn write_first_host_line(record: &mut impl Write, network: &Handle) -> Result<(), Failure> {
    writeln!(
        record,
        "{}",
        told_of_the_first_host(&format!("network {}:", network.as_str()))
    )
    .map_err(Failure::Output)
}

/// Writes the line telling that the host has another relay and what to do about running sessions.
fn write_relay_replaced_line(
    record: &mut impl Write,
    network: &Handle,
    host_line: &HostAddr,
) -> Result<(), Failure> {
    writeln!(
        record,
        "network {}: the host now has relay {}. End the network's running sessions, and any other host of it that runs here, run this again until it prints nothing, then start them: one that runs can write the old relay back",
        network.as_str(),
        host_line.relay.as_str()
    )
    .map_err(Failure::Output)
}

/// Writes the invitation of the configured network to `result`.
fn show_invitation(
    network: &Handle,
    directories: &Directories,
    filesystem: &impl NetworkFilesystem,
    result: &mut impl Write,
) -> Result<(), Failure> {
    let (config_file, config) = load_configured_network(network, directories, filesystem)?;
    let line = invitation_line(network, &config, &config_file)?;
    writeln!(result, "{line}").map_err(Failure::Output)
}

/// Writes the owner key's line to `result` and what it is to `record`.
fn show_owner_key(
    network: &Handle,
    directories: &Directories,
    filesystem: &impl NetworkFilesystem,
    result: &mut impl Write,
    record: &mut impl Write,
) -> Result<(), Failure> {
    let owner = owner_key(network, directories, filesystem)?;
    writeln!(result, "{}", owner_line_of(&owner)).map_err(Failure::Output)?;
    writeln!(
        record,
        "the line on standard output is the owner key of network {}: whoever reads it can add a relay to the network, so keep it where you keep passwords",
        network.as_str()
    )
    .map_err(Failure::Output)
}

/// Reads the network's configuration, a missing file being a network not configured.
pub(super) fn load_configured_network(
    network: &Handle,
    directories: &Directories,
    filesystem: &impl NetworkFilesystem,
) -> Result<(PathBuf, NetworkConfig), Failure> {
    let config_file = directories.network_config_file(network);
    match read_network_config(filesystem, &config_file) {
        Ok(config) => Ok((config_file, config)),
        Err(ConfigError::Read { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
            Err(Failure::NetworkNotConfigured {
                network: network.clone(),
            })
        }
        Err(refusal) => Err(refusal.into()),
    }
}

/// The host a host address line names, as configured by the operator.
pub(super) fn configured_host(address: &HostAddr) -> Result<Host, Failure> {
    let id = wire::WirePublicKey::from(host_public_key(address)?);
    Ok(Host::configured(id, &address.relay))
}

/// The public key of the host a host address line names.
fn host_public_key(address: &HostAddr) -> Result<PublicKey, Failure> {
    public_key_of(&address.id).ok_or(Failure::HostNodeIdNotAKey)
}

/// The key as an Ed25519 public key, none when its bytes are not one.
fn public_key_of(key: &wire::WirePublicKey) -> Option<PublicKey> {
    PublicKey::from_bytes(key.as_bytes()).ok()
}

/// The one line that invites to the network of the configuration.
fn invitation_line(
    network: &Handle,
    config: &NetworkConfig,
    config_file: &Path,
) -> Result<String, Failure> {
    render_invitation(&invitation_of(network, config, config_file)?).map_err(Failure::Invitation)
}

/// The invitation of a configuration that names at least one host.
fn invitation_of(
    network: &Handle,
    config: &NetworkConfig,
    config_file: &Path,
) -> Result<Invitation, Failure> {
    if config.hosts.is_empty() {
        return Err(Failure::NetworkHasNoHost {
            network: network.clone(),
        });
    }
    invitation_naming_every_host(network, config, config_file)
}

/// What the configuration says of its network in an invitation's shape, with however many hosts it names.
pub(super) fn invitation_naming_every_host(
    network: &Handle,
    config: &NetworkConfig,
    config_file: &Path,
) -> Result<Invitation, Failure> {
    let secret = parse_network_secret(&config.secret).map_err(stored_key(SECRET_FIELD))?;
    let owner = parse_public_key(&config.owner).map_err(stored_key(OWNER_FIELD))?;
    let hosts = config
        .hosts
        .iter()
        .enumerate()
        .map(|(index_in_hosts, host)| host_address_of(host, index_in_hosts, config_file))
        .collect::<Result<_, _>>()?;
    Ok(Invitation {
        v: Version::CURRENT,
        network: network.as_str().to_owned(),
        secret,
        owner: wire::WirePublicKey::from(owner),
        hosts,
    })
}

/// The host address line of a configured host, refusing a stored key or relay that is unusable.
fn host_address_of(
    host: &Host,
    index_in_hosts: usize,
    config_file: &Path,
) -> Result<HostAddr, Failure> {
    let id = public_key_of(&host.id).ok_or(Failure::StoredKey {
        field: HOST_ID_FIELD,
        source: KeyError::NotAnEd25519PublicKey,
    })?;
    let relay = host.wire_relay(index_in_hosts, config_file)?;
    Ok(HostAddr {
        v: Version::CURRENT,
        id: wire::WirePublicKey::from(id),
        relay,
    })
}

/// Turns a key error into the failure naming the configuration field.
fn stored_key(field: &'static str) -> impl FnOnce(KeyError) -> Failure {
    move |source| Failure::StoredKey { field, source }
}

/// Writes the certificate the owner key makes for the host to `result`.
fn certify_host(
    network: &Handle,
    host_line: &HostAddr,
    directories: &Directories,
    filesystem: &impl NetworkFilesystem,
    result: &mut impl Write,
) -> Result<(), Failure> {
    let owner = owner_key(network, directories, filesystem)?;
    let host = host_public_key(host_line)?;
    let certificate = sign_host_certificate(&owner, &host);
    writeln!(result, "{}", render_host_certificate(&certificate)).map_err(Failure::Output)
}

/// The network's owner key from its file, refusing a machine that holds none and a file that holds no key.
pub(super) fn owner_key(
    network: &Handle,
    directories: &Directories,
    filesystem: &impl NetworkFilesystem,
) -> Result<SecretKey, Failure> {
    let owner_key_file = directories.owner_key_file(network);
    let owner_key_text =
        filesystem
            .read_text(&owner_key_file)
            .map_err(|source| match source.kind() {
                io::ErrorKind::NotFound => Failure::NoOwnerKey {
                    network: network.clone(),
                },
                _ => io_failure(&owner_key_file)(source),
            })?;
    parse_secret_key(&owner_key_text).map_err(|source| Failure::OwnerKeyUnreadable {
        path: owner_key_file,
        source,
    })
}
