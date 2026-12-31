//! The commands about a network that a person types to the keeper, and the making of a network's files.

use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use clap::Subcommand;
use estafette::cli::guide::{GUIDE_ADDRESS, as_the_guide_shows};
use estafette::cli::handed_invitation::{
    InvitationUnusable, OR_AN_INVITATION_OF_THIS_VERSION, configuration_of_invitation,
    configured_host, host_public_key, invited_network, prepare_host_command,
    show_invitation_command,
};
use estafette::cli::host_setup::needing_the_network_too;
use estafette::cli::infra::RelayDomain;
use estafette::cli::lines::{add_host_command, remove_host_command};
use estafette::cli::make_network::new_network_text;
use estafette::config::{AcceptedValue, ConfigError, HOST_RELAY_FIELD, Host, NetworkConfig};
use estafette::crypto::{
    HOST_CERTIFICATE_HEX_CHARS, KEY_LEN, render_host_certificate, sign_host_certificate,
};
use estafette::dirs::OperatingSystemFilesystem;
use estafette::event::ExitStatus;
use estafette::handle::{Handle, HandleError, LOCAL_NETWORK};
use estafette::invite::{
    HOST_LINE_PREFIX, INVITATION_PREFIX, InviteError, parse_host_line, parse_invitation,
    render_invitation,
};
use estafette::keys::{
    KeyError, generate_secret_key, parse_network_secret, parse_public_key, parse_secret_key,
    render_public_key, render_secret_key,
};
use estafette::program::join_network_command;
use estafette::wire::{self, HostAddr, Invitation, Version};
use estafette_private_entry::{
    LeftBehind, OWNER_ONLY_FILE_MODE, write_atomically, write_new_file_atomically,
};
use estafette_trace::{INVITATION_VARIABLE, OWNER_KEY_VARIABLE, OWNER_LINE_PREFIX, Variable};
use iroh::{RelayUrl, SecretKey};

use crate::cards::{CardRegistryReader, NETWORK_HELP};
use crate::free_directory::{FreeDirectory, LockedDirectory, Locking};
use crate::handed::{HandedRefused, HandedValues, NetworkSources, owner_line_of};
use crate::host_answers::WhoAnswers;
use crate::in_the_way::{FileTextReader, LinkToNothing, told_with_its_act};
use crate::invited::InvitationNotTaken;
use crate::kept_directories::{
    EVERY_BASE_NEEDED, KeeperFilesystem, KeptDirectories, KeptDirectoriesError,
    network_config_file_name, owner_key_file_name, removed_hosts_file_name,
};
use crate::network_file::{
    COMMAND_LOCK_WAIT, NetworkFileError, RelayChange, StandingNetworkFiles, StoredKey, UnixSeconds,
    hosts_merged_into, key_of_no_use, network_read, public_key_of_host, record_host, rewrite,
    write_no_network_here,
};
use crate::place::NetworksDirectory;
use crate::prepare_host::{
    KeptHost, add_prepared_host, left_to_do_for, parse_new_host_domain, prepare_host_long_about,
    record_prepared_host, write_setup_line,
};
use crate::refusal::{A_RUNNING_SERVER_TOO, Refusal};
use crate::remove_host::{
    HostNamed, HostNotRemoved, HostToRemove, REMOVE_HOST_ABOUT, REMOVE_HOST_LONG_ABOUT,
    parse_host_named,
};
use crate::removed_hosts::RemovedHosts;

const CREATE_ABOUT: &str = "Create a network on this machine";
const JOIN_ABOUT: &str = "Join a network from an invitation";
const ADD_HOST_ABOUT: &str = "Add a host to a configured network";
const SHOW_INVITATION_ABOUT: &str = "Print the invitation of a configured network";
const SHOW_OWNER_KEY_ABOUT: &str = "Print the owner key of a network created here";
const CERTIFY_ABOUT: &str = "Sign a host's node id with the owner key";
const PREPARE_HOST_ABOUT: &str = "Make a new host and print the line it starts from";
const REFUSAL_AND_LEFT_BEHIND_JOINER: &str = "; ";
/// The guide's section that tells how a session comes to serve one of several networks.
const GUIDE_SECTION_ON_SEVERAL_NETWORKS: &str = "#use-more-than-one-network";

/// What the lines of `create` and `join` tell of the sessions here, as their help says it.
const SESSIONS_HERE_ARE_TOLD_OF: &str = "what a session for which nobody names a network does from then on, and, where that passes by the new network or the one it served until then, the setting that names such a network";

/// Where a person types the setting that names a session's network.
const BEFORE_THE_AGENTS_COMMAND: &str = "before the command that starts the agent";

/// What a refusal of the invitation typed names in place of a file, since none stands.
const THE_INVITATION: &str = "the invitation";

/// The long help of the create command.
fn create_long_about() -> String {
    format!(
        "Create a network on this machine.\n\nReads: whether a configuration file of that name exists.\nProduces: the network configuration file and the owner key file, both readable by you alone; on stderr {SESSIONS_HERE_ARE_TOLD_OF}. The configuration names no host yet, so there is no invitation until it has a host.\nRefuses: a network name that breaks this rule: {}; a network that already has a configuration file or an owner key file here.",
        HandleError::NotAHandle
    )
}

/// The long help of the join command.
fn join_long_about() -> String {
    format!(
        "Join a network from an invitation string.\n\nReads: the invitation argument.\nProduces: the network configuration file, readable by you alone, with the hosts the invitation names but for those taken out of that network here; on stderr, where another network is here already and {INVITATION_VARIABLE} is not set, {SESSIONS_HERE_ARE_TOLD_OF}.\nRefuses: text that does not start with `{INVITATION_PREFIX}` followed by lowercase hexadecimal; an invitation naming no host, or none but those taken out here; an invitation whose owner or a host node id is not an Ed25519 public key; a network that already has a configuration file here."
    )
}

/// The long help of the add-host command.
fn add_host_long_about() -> String {
    format!(
        "Add a host to the hosts of a network already configured here.\n\nReads: the network configuration file and the host address line argument.\nProduces: the configuration file rewritten with the host added as configured by you; a host the file already names takes the relay of the line; on stderr, for such a host and for the network's first, what the running sessions of the network need; one that {} took out at that domain is taken off the list of those, and nothing is said of it.\nRefuses: a line that does not start with `{HOST_LINE_PREFIX}` followed by lowercase hexadecimal; a node id that is not an Ed25519 public key; a network with no configuration file here; a relay that is not {}.",
        remove_host_command("<network>", "<domain>"),
        AcceptedValue::RelayUrl
    )
}

const SHOW_INVITATION_LONG_ABOUT: &str = "Print the invitation string of a network configured here.\n\nReads: the network configuration file and the list of the hosts taken out.\nProduces: one invitation string on stdout, which names none of those.\nRefuses: a network with no configuration file here; a network whose configuration names no host, or none but those taken out.";

/// The long help of the show-owner-key command.
fn show_owner_key_long_about() -> String {
    format!(
        "Print the owner key of a network as one line.\n\nReads: the owner key file of the network, and its configuration file where one stands.\nProduces: one line on stdout, `{OWNER_LINE_PREFIX}` and 64 lowercase hexadecimal characters; on stderr what it is.\nWhoever reads the line can add a relay to the network, so it belongs where passwords are kept. `network prepare-host` takes it from {OWNER_KEY_VARIABLE} where no owner key file stands.\nRefuses: a network with no owner key file here; an owner key that is not the network's."
    )
}

/// The long help of the certify command.
fn certify_long_about() -> String {
    format!(
        "Sign a host's node id with the owner key of a network.\n\nReads: the owner key file of the network, its configuration file where one stands, and the host address line argument.\nProduces: the host certificate, {HOST_CERTIFICATE_HEX_CHARS} lowercase hexadecimal characters, on stdout.\nRefuses: a network with no owner key file on this machine; an owner key that is not the network's; a line that does not start with `{HOST_LINE_PREFIX}` followed by lowercase hexadecimal; a node id that is not an Ed25519 public key."
    )
}

/// What the help says of the host address line a command takes.
fn host_line_help() -> String {
    format!("The line starting with `{HOST_LINE_PREFIX}` that the host prints")
}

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
fn invitation_to_join_by_help() -> String {
    format!(
        "The line that {} prints",
        show_invitation_command("<network>")
    )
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
        #[arg(help = invitation_to_join_by_help(), value_parser = parse_invitation_to_join_by)]
        invitation: Invitation,
    },
    #[command(about = ADD_HOST_ABOUT, long_about = add_host_long_about())]
    AddHost {
        #[arg(help = NETWORK_HELP)]
        network: Handle,
        #[arg(help = host_line_help(), value_parser = parse_host_line)]
        host_line: HostAddr,
    },
    #[command(about = REMOVE_HOST_ABOUT, long_about = REMOVE_HOST_LONG_ABOUT)]
    RemoveHost {
        #[arg(help = NETWORK_HELP)]
        network: Handle,
        /// The domain of the host, such as `relay.example.com`; where several hosts stand there, the id of the one that is gone, as the refusal of the domain names it
        #[arg(value_name = "DOMAIN", value_parser = parse_host_named)]
        named: HostNamed,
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
    #[command(about = PREPARE_HOST_ABOUT, long_about = prepare_host_long_about())]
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
pub trait NetworkFilesystem: StandingNetworkFiles {
    /// Writes the contents whole to a new file readable by its owner alone, through a temporary file beside it linked into place, refusing a path that exists.
    ///
    /// # Errors
    ///
    /// Fails with `AlreadyExists` when the path exists, with the operating system's error when the file cannot be written or linked, and with a `LeftBehind` error naming the temporary file when its removal fails too.
    fn create_new_owner_only_file(&self, path: &Path, contents: &str) -> io::Result<()>;

    /// Writes the contents whole in the place of a file, readable by its owner alone, through a temporary file beside it.
    ///
    /// # Errors
    ///
    /// Fails with the operating system's error when the file cannot be written or renamed.
    fn replace_owner_only_file(&self, path: &Path, contents: &str) -> io::Result<()>;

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

    /// Replaces the file atomically with the owner-only mode.
    fn replace_owner_only_file(&self, path: &Path, contents: &str) -> io::Result<()> {
        write_atomically(path, contents)
    }

    /// Removes the file with `fs::remove_file`.
    fn remove_file(&self, path: &Path) -> io::Result<()> {
        fs::remove_file(path)
    }
}

/// Writes the configuration whole, without the removed hosts and the learned ones that expired, as the file of a network that has none here.
///
/// # Errors
///
/// Returns [`NetworkToServeError`] where a file of the network stands, where the removed hosts leave none, or where one cannot be made.
pub fn write_first_file_of_network(
    network: &Handle,
    config: &NetworkConfig,
    removed: &RemovedHosts,
    alone: &LockedDirectory,
    config_file: &Path,
    now: UnixSeconds,
    filesystem: &impl NetworkFilesystem,
) -> Result<(), NetworkToServeError> {
    let kept = NetworkConfig {
        hosts: hosts_merged_into(config, config, removed, now).map_err(Failure::Config)?,
        ..config.clone()
    };
    Ok(write_new_network_file(
        network,
        &kept,
        removed,
        alone,
        config_file,
        filesystem,
    )?)
}

/// Which file of a network of that name stands in the way.
#[derive(Debug)]
pub enum StandingFile {
    Configuration(PathBuf),
    OwnerKeyAlone(PathBuf),
}

/// Why a network command failed, printed as its message alone.
#[derive(Debug)]
pub enum Failure {
    Directories(KeptDirectoriesError),
    Config(NetworkFileError),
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
    HostNotRemoved(Box<HostNotRemoved>),
    EveryInvitedHostRemoved {
        network: Handle,
        list: PathBuf,
    },
    RelayAlreadyNamed {
        network: Handle,
        domain: RelayDomain,
    },
    SetupLineNotWritten {
        source: io::Error,
        kept: Option<KeptHost>,
    },
    SetupLineNotWrittenBesideNoOwnFile {
        source: io::Error,
        relay: RelayUrl,
        refusal: NetworkFileError,
    },
    InvitationUnusable(InvitationUnusable),
    NoOwnerKey {
        network: Handle,
    },
    OwnerKeyOfAnotherNetwork {
        network: Handle,
        origin: OwnerKeyOrigin,
    },
    /// The name of the network's file or of its owner key is that of a link whose file is not there.
    LinkedToNothing(LinkToNothing),
    Handed(HandedRefused),
    OwnerKeyUnreadable {
        path: PathBuf,
        source: KeyError,
    },
    Invitation(InviteError),
    OwnerKeyLeftBehind {
        path: PathBuf,
        source: io::Error,
        failed_write: Box<Self>,
    },
}

/// Where an owner key was read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnerKeyOrigin {
    File(PathBuf),
    /// The variable that hands one over.
    Variable,
}

impl OwnerKeyOrigin {
    /// What a person does with an owner key from there that is not the network's.
    const fn act(&self) -> &'static str {
        match self {
            Self::File(_) => {
                "move it to another place and keep it, since its own network gets no host without it"
            }
            Self::Variable => "prepare the host where the network was made",
        }
    }
}

impl fmt::Display for OwnerKeyOrigin {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File(path) => write!(formatter, "{}", path.display()),
            Self::Variable => write!(formatter, "{OWNER_KEY_VARIABLE}"),
        }
    }
}

/// How the files of a network in the directory are moved away, which ends the network there.
pub fn giving_a_network_up(network: &Handle, directory: &Path) -> String {
    format!(
        "end its sessions, and its host if one runs here, and move {}, and {} and {} if they are there, out of `{}`. Keep the owner key: without it that network never gets another host",
        network_config_file_name(network),
        owner_key_file_name(network),
        removed_hosts_file_name(network),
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
            "network {network_name} has no file here, only its owner key, which was left unchanged. Put {} back beside it in `{}`, or move {}, and {} if it is there, out of there and run this again. Keep the key: without it that network never gets another host",
            network_config_file_name(network),
            owner_key_file.parent().unwrap_or(owner_key_file).display(),
            owner_key_file_name(network),
            removed_hosts_file_name(network)
        ),
    }
}

impl Failure {
    /// The refusal of the keeper, with what a person does to end it where a file or a directory is closed.
    fn with_its_act(&self, filesystem: &impl FileTextReader) -> String {
        if let Self::Io { path, source } = self {
            told_with_its_act(self, path, source, filesystem)
        } else {
            self.to_string()
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Directories(source) => write!(formatter, "{source}"),
            Self::Config(source) => write!(formatter, "{source}"),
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
                write_no_network_here(formatter, network.as_str())
            }
            Self::NetworkHasNoHost { network } => write_no_host(formatter, network),
            Self::HostNotRemoved(refusal) => write!(formatter, "{refusal}"),
            Self::EveryInvitedHostRemoved { network, list } => write!(
                formatter,
                "every host that the invitation names was taken out of network {} here, so nothing was written. Use an invitation that names another host, or, if one of these is to be reached again, move {} to another place and run this again",
                network.as_str(),
                list.display()
            ),
            Self::RelayAlreadyNamed { network, domain } => {
                write_relay_already_named(formatter, network, domain)
            }
            Self::SetupLineNotWritten { source, kept } => {
                write_setup_line_not_written(formatter, source, kept.as_ref())
            }
            Self::SetupLineNotWrittenBesideNoOwnFile {
                source,
                relay,
                refusal,
            } => write!(
                formatter,
                "cannot write the setup line: {source}; {refusal}, so nothing was changed there; a file moved away still names the host with the relay {relay}: remove that entry before you put the file back"
            ),
            Self::InvitationUnusable(refusal) => write!(formatter, "{refusal}"),
            Self::NoOwnerKey { network } => write!(
                formatter,
                "network {network} has no owner key here: run this where the network was made, or where a backup of {owner_key_file} stands beside the network's file. To make a new host without that file, {prepare_it} also takes the owner key from {OWNER_KEY_VARIABLE}, and the network from its invitation in {INVITATION_VARIABLE}",
                network = network.as_str(),
                owner_key_file = owner_key_file_name(network),
                prepare_it = prepare_host_command(network.as_str())
            ),
            Self::Handed(refusal) => write!(formatter, "{refusal}"),
            Self::OwnerKeyOfAnotherNetwork { network, origin } => write!(
                formatter,
                "{origin} is not the owner key of the network `{}` here, so no session accepts a host that it certifies: {}",
                network.as_str(),
                origin.act()
            ),
            Self::LinkedToNothing(link) => write!(formatter, "{link}"),
            Self::OwnerKeyUnreadable { path, source } => {
                write!(
                    formatter,
                    "{}: the owner key is not usable: {source}",
                    path.display()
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
                failed_write,
                path.display()
            ),
        }
    }
}

/// Writes that the network names no host and so has no invitation, and every way to one.
fn write_no_host(formatter: &mut fmt::Formatter<'_>, network: &Handle) -> fmt::Result {
    write!(
        formatter,
        "network {network} names no host here, so it has no invitation. If a host of this same network runs already, add it with `{}`, the line that host printed at its start. If your host belongs to another network of this name, as one made on another machine does, join that one with {}. Else set one up: it begins with {}, {}",
        add_host_command(network),
        join_network_command(),
        prepare_host_command(network.as_str()),
        as_the_guide_shows(),
        network = network.as_str()
    )
}

/// Writes that a host of the domain stands in the network's file, and from what that host starts.
fn write_relay_already_named(
    formatter: &mut fmt::Formatter<'_>,
    network: &Handle,
    domain: &RelayDomain,
) -> fmt::Result {
    write!(
        formatter,
        "network {network} already names a host with the relay {relay}, and two hosts of one domain would take each other's members. That host starts from its setup line or, where it has run, from its own files, {guide}. {needing_the_network}. With neither line nor files, prepare a host of another domain",
        network = network.as_str(),
        relay = domain.url(),
        guide = as_the_guide_shows(),
        needing_the_network = needing_the_network_too()
    )
}

/// Says why the setup line was not written and whether the network's file still holds the host.
fn write_setup_line_not_written(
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
            config_file.display()
        ),
    }
}

/// A network command that could not run, stated for whoever ran it.
#[derive(Debug)]
pub struct NetworkCommandError(pub Failure);

impl fmt::Display for NetworkCommandError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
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
        Self::Config(source.into())
    }
}

impl From<NetworkFileError> for Failure {
    fn from(source: NetworkFileError) -> Self {
        Self::Config(source)
    }
}

impl From<HostNotRemoved> for Failure {
    fn from(refusal: HostNotRemoved) -> Self {
        Self::HostNotRemoved(Box::new(refusal))
    }
}

impl From<InvitationUnusable> for Failure {
    fn from(refusal: InvitationUnusable) -> Self {
        Self::InvitationUnusable(refusal)
    }
}

/// What a program hands a typed network command of the machine it runs on.
pub struct MachineAtHand<'machine, Filesystem, FillFromSecureSource> {
    pub directories: &'machine KeptDirectories,
    pub filesystem: &'machine Filesystem,
    pub fill_from_secure_source: FillFromSecureSource,
    pub who_answers: &'machine WhoAnswers<'machine>,
}

/// A command with all that its refusals rest on, the only way to its running: for one that writes the lock on the networks' directory, and for one that makes a network the names that were found free under it.
pub enum JudgedCommand<'typed> {
    Create {
        to_create: NetworkToCreate<'typed>,
        alone: LockedDirectory,
    },
    Join {
        to_join: NetworkToJoin,
        alone: LockedDirectory,
    },
    AddHost {
        network: &'typed Handle,
        host_line: &'typed HostAddr,
        alone: LockedDirectory,
        now: UnixSeconds,
    },
    RemoveHost(HostToRemove<'typed>),
    ShowInvitation {
        network: &'typed Handle,
    },
    ShowOwnerKey {
        network: &'typed Handle,
    },
    PrepareHost {
        network: &'typed Handle,
        domain: &'typed RelayDomain,
        /// None where the networks' directory does not stand, and so no file that the host could be added to.
        alone: Option<LockedDirectory>,
        now: UnixSeconds,
    },
    Certify {
        network: &'typed Handle,
        host_line: &'typed HostAddr,
    },
}

impl<'typed> JudgedCommand<'typed> {
    /// Waits, for a command that writes, until no other keeper writes a network's file, and makes their directory where it is missing for a network to create or to join, whose name is free here.
    ///
    /// # Errors
    ///
    /// Refuses, having made nothing, what stands under a new name, a directory that takes no file, and a host for a network where none can be; a directory that gives no lock is refused once it is made.
    pub fn of(
        command: &'typed NetworkCommand,
        now: UnixSeconds,
        directories: &KeptDirectories,
        filesystem: OperatingSystemFilesystem,
        locking: Locking,
    ) -> Result<Self, Refusal> {
        let networks = || NetworksDirectory::of(directories, EVERY_BASE_NEEDED);
        let alone_where_they_stand =
            || LockedDirectory::if_it_stands(&directories.networks_directory(), locking);
        Ok(match command {
            NetworkCommand::Create { network } => {
                let (alone, to_create) =
                    FreeDirectory::looked_for(networks(), filesystem, locking, || {
                        Ok(NetworkToCreate::looked_for(
                            network,
                            directories,
                            &filesystem,
                        )?)
                    })?
                    .made()?;
                Self::Create { to_create, alone }
            }
            NetworkCommand::Join { invitation } => {
                let (alone, to_join) =
                    FreeDirectory::looked_for(networks(), filesystem, locking, || {
                        Ok(NetworkToJoin::looked_for(
                            invitation,
                            directories,
                            &filesystem,
                        )?)
                    })?
                    .made()?;
                Self::Join { to_join, alone }
            }
            NetworkCommand::AddHost { network, host_line } => Self::AddHost {
                network,
                host_line,
                alone: alone_where_they_stand()?.ok_or_else(|| not_configured(network))?,
                now,
            },
            NetworkCommand::RemoveHost { network, named } => Self::RemoveHost(HostToRemove {
                network,
                named,
                alone: alone_where_they_stand()?.ok_or_else(|| not_configured(network))?,
                now,
            }),
            NetworkCommand::ShowInvitation { network } => Self::ShowInvitation { network },
            NetworkCommand::ShowOwnerKey { network } => Self::ShowOwnerKey { network },
            NetworkCommand::PrepareHost { network, domain } => Self::PrepareHost {
                network,
                domain,
                alone: alone_where_they_stand()?,
                now,
            },
            NetworkCommand::Certify { network, host_line } => Self::Certify { network, host_line },
        })
    }
}

/// The refusal of a network that has no file here.
pub fn not_configured(network: &Handle) -> Failure {
    Failure::NetworkNotConfigured {
        network: network.clone(),
    }
}

/// The directories that a typed network command works in, as the environment names them and as the filesystem makes or judges them.
///
/// # Errors
///
/// Returns [`NetworkCommandError`] naming the directory that cannot be resolved or made.
pub fn directories_of_typed(
    environment: impl Fn(Variable) -> Option<OsString>,
    filesystem: &impl KeeperFilesystem,
) -> Result<KeptDirectories, NetworkCommandError> {
    KeptDirectories::establish_where_writable(environment, filesystem, EVERY_BASE_NEEDED)
        .map_err(|refused| NetworkCommandError(Failure::Directories(refused)))
}

/// Runs the network command as it was typed to the program, on the machine and with what the environment hands over, writing the result to `result` and the run record to `record`.
///
/// # Errors
///
/// Returns [`NetworkCommandError`] naming what the operator must change.
pub fn run_typed(
    command: JudgedCommand<'_>,
    environment: impl Fn(Variable) -> Option<OsString>,
    machine: MachineAtHand<'_, impl NetworkFilesystem, impl FnMut(&mut [u8; KEY_LEN])>,
    result: &mut impl Write,
    record: &mut impl Write,
) -> Result<(), NetworkCommandError> {
    run_command(
        command,
        &NetworkSources {
            directories: machine.directories,
            handed: HandedValues::in_environment(&environment),
        },
        machine.filesystem,
        machine.fill_from_secure_source,
        machine.who_answers,
        result,
        record,
    )
    .map_err(NetworkCommandError)
}

/// The setting by which a session serves the network, as a person types it.
fn setting_that_names(network: &Handle) -> String {
    format!("`{}={}`", Variable::Network, network.as_str())
}

/// That the guide shows how a session is led to one of several networks.
fn as_the_guide_shows_of_several_networks() -> String {
    format!("as {GUIDE_ADDRESS}{GUIDE_SECTION_ON_SEVERAL_NETWORKS} shows")
}

/// Why the network to work on could not be settled.
#[derive(Debug)]
pub enum NetworkToServeError {
    /// Nobody names a network, and the machine has several and none of the default name.
    NameNeeded(Vec<Handle>),
    /// The invitation handed over is not taken.
    Invitation(InvitationNotTaken),
    /// The machine's networks could not be read, or the network's file not written.
    Failed(NetworkCommandError),
}

impl NetworkToServeError {
    /// The refusal with what a person does to end it where a file or a directory is closed.
    #[must_use]
    pub fn with_its_act(&self, filesystem: &impl FileTextReader) -> String {
        match self {
            Self::Failed(NetworkCommandError(failure)) => failure.with_its_act(filesystem),
            Self::NameNeeded(_) | Self::Invitation(_) => self.to_string(),
        }
    }
}

impl fmt::Display for NetworkToServeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NameNeeded(networks) => write!(
                formatter,
                "{}. Set {} to the name of the one to work on. {A_RUNNING_SERVER_TOO}",
                told_of_no_local_among(networks),
                Variable::Network
            ),
            Self::Invitation(refusal) => write!(formatter, "{refusal}"),
            Self::Failed(source) => write!(formatter, "{source}"),
        }
    }
}

/// That the networks are here and that none of them is `local`, without the end of the sentence.
fn told_of_no_local_among(networks: &[Handle]) -> String {
    format!(
        "There are several networks here and none is named `{LOCAL_NETWORK}`: {}",
        names_of(networks)
    )
}

/// The names of the networks in their order, as a message lists them.
pub fn names_of<'network>(networks: impl IntoIterator<Item = &'network Handle>) -> String {
    let names: Vec<&str> = networks.into_iter().map(Handle::as_str).collect();
    names.join(", ")
}

impl From<Failure> for NetworkToServeError {
    fn from(source: Failure) -> Self {
        Self::Failed(NetworkCommandError(source))
    }
}

impl From<InvitationNotTaken> for NetworkToServeError {
    fn from(refusal: InvitationNotTaken) -> Self {
        Self::Invitation(refusal)
    }
}

impl From<NetworkCommandError> for NetworkToServeError {
    fn from(source: NetworkCommandError) -> Self {
        Self::Failed(source)
    }
}

/// Which of the networks of a machine is served where nobody names one.
enum ServedUnnamed {
    /// None is here.
    NoneYet,
    One(Handle),
    /// None of these, of which there are several and none is `local`.
    NoneOf(Vec<Handle>),
}

impl ServedUnnamed {
    /// `local` where it is among the networks, else the only one.
    fn among(networks: Vec<Handle>) -> Self {
        let local = Handle::local_network();
        match networks.as_slice() {
            [] => Self::NoneYet,
            [only] => Self::One(only.clone()),
            several if several.contains(&local) => Self::One(local),
            _several => Self::NoneOf(networks),
        }
    }

    /// The one that is served once the new network is here beside those that stand.
    fn beside(new: &Handle, mut standing: Vec<Handle>) -> Self {
        standing.push(new.clone());
        Self::among(in_name_order(standing))
    }
}

/// What a new network changes for a session for which nobody names a network, by what stands here before it.
enum ChangeForTheUnnamed {
    /// It serves the new one, the first here.
    ServesTheFirst,
    /// It goes on in this other one.
    StaysIn(Handle),
    /// It serves the new one in place of this other one.
    LeavesFor(Handle),
    /// It serves the new one and was refused until now.
    IsRefusedNoMore,
    /// It is refused among the several and served the one before until now.
    IsRefusedFromNowOn {
        before: Handle,
        several: Vec<Handle>,
    },
    /// It is refused among these, as before.
    StaysRefused(Vec<Handle>),
}

impl ChangeForTheUnnamed {
    /// The change that the new network brings beside those that stand.
    fn by(new: &Handle, standing: Vec<Handle>) -> Self {
        let until_now = ServedUnnamed::among(standing.clone());
        match (until_now, ServedUnnamed::beside(new, standing)) {
            (ServedUnnamed::NoneYet, _) | (_, ServedUnnamed::NoneYet) => Self::ServesTheFirst,
            (ServedUnnamed::One(before), ServedUnnamed::One(now)) if now == *new => {
                Self::LeavesFor(before)
            }
            (ServedUnnamed::One(_), ServedUnnamed::One(now)) => Self::StaysIn(now),
            (ServedUnnamed::NoneOf(_), ServedUnnamed::One(_)) => Self::IsRefusedNoMore,
            (ServedUnnamed::One(before), ServedUnnamed::NoneOf(several)) => {
                Self::IsRefusedFromNowOn { before, several }
            }
            (ServedUnnamed::NoneOf(_), ServedUnnamed::NoneOf(several)) => {
                Self::StaysRefused(several)
            }
        }
    }

    /// The change with what leads a session to a network that it does not serve, as it goes on after the name of the new network.
    fn told_of(&self, new: &Handle) -> String {
        match self {
            Self::ServesTheFirst | Self::IsRefusedNoMore => {
                ": sessions here can join it now".to_owned()
            }
            Self::StaysIn(other) => passed_by(
                new,
                &format!("serves network {}, which is here too", other.as_str()),
            ),
            Self::LeavesFor(before) => format!(
                ", and a session for which nobody names a network serves it from now on, in place of {}; {} {BEFORE_THE_AGENTS_COMMAND}, {}",
                before.as_str(),
                way_back_to(before),
                as_the_guide_shows_of_several_networks()
            ),
            Self::IsRefusedFromNowOn { before, several } => format!(
                "{}; {} there",
                refused_among(new, several),
                way_back_to(before)
            ),
            Self::StaysRefused(several) => refused_among(new, several),
        }
    }
}

/// That a session for which nobody names a network does this in place of serving the new one, and what leads one there.
fn passed_by(new: &Handle, done_instead: &str) -> String {
    format!(
        ", but a session for which nobody names a network {done_instead}. {} {BEFORE_THE_AGENTS_COMMAND} leads its session to {}, {}",
        setting_that_names(new),
        new.as_str(),
        as_the_guide_shows_of_several_networks()
    )
}

/// That a session for which nobody names a network is refused among the several, and what leads one to the new network.
fn refused_among(new: &Handle, several: &[Handle]) -> String {
    passed_by(
        new,
        &format!("is refused now. {}", told_of_no_local_among(several)),
    )
}

/// What a session needs that is started to serve the network which was served until now where nobody named one.
fn way_back_to(before: &Handle) -> String {
    format!(
        "a new one that is to serve {} needs {}",
        before.as_str(),
        setting_that_names(before)
    )
}

/// The network here that is worked on where nobody names one, none where none is here.
///
/// # Errors
///
/// Returns [`NetworkToServeError`] where several networks stand and none is `local`, and where the networks here cannot be listed.
pub fn network_of_this_machine(
    directories: &KeptDirectories,
    filesystem: &impl CardRegistryReader,
) -> Result<Option<Handle>, NetworkToServeError> {
    match ServedUnnamed::among(configured_networks(directories, filesystem)?) {
        ServedUnnamed::NoneYet => Ok(None),
        ServedUnnamed::One(network) => Ok(Some(network)),
        ServedUnnamed::NoneOf(several) => Err(NetworkToServeError::NameNeeded(several)),
    }
}

/// Creates the network, leaving the one another session made in the same moment, and completing one whose maker left only its owner key.
///
/// # Errors
///
/// Returns [`NetworkCommandError`] when the network could not be made.
pub fn create_network_unless_another_session_does(
    network: &Handle,
    alone: &LockedDirectory,
    directories: &KeptDirectories,
    filesystem: &impl NetworkFilesystem,
    fill_from_secure_source: impl FnMut(&mut [u8; KEY_LEN]),
) -> Result<(), NetworkCommandError> {
    network_created_or_left(
        network,
        alone,
        directories,
        filesystem,
        fill_from_secure_source,
    )
    .map_err(NetworkCommandError)
}

/// Creates the network, as `create_network_unless_another_session_does` says, naming each failure by its own variant.
fn network_created_or_left(
    network: &Handle,
    alone: &LockedDirectory,
    directories: &KeptDirectories,
    filesystem: &impl NetworkFilesystem,
    mut fill_from_secure_source: impl FnMut(&mut [u8; KEY_LEN]),
) -> Result<(), Failure> {
    let config_file = directories.network_config_file(network);
    let owner = new_or_left_owner_key(
        network,
        alone,
        directories,
        filesystem,
        &mut fill_from_secure_source,
    )?;
    match write_new_network_config(
        network,
        owner.secret(),
        alone,
        &config_file,
        filesystem,
        fill_from_secure_source,
    ) {
        Ok(()) => {
            write_owner_key(network, owner.secret(), alone, directories, filesystem).map(drop)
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
    alone: &LockedDirectory,
    directories: &KeptDirectories,
    filesystem: &impl NetworkFilesystem,
    fill_from_secure_source: impl FnMut(&mut [u8; KEY_LEN]),
) -> Result<SessionOwnerKey, Failure> {
    let owner = generate_secret_key(fill_from_secure_source);
    match write_owner_key(network, &owner, alone, directories, filesystem)? {
        OwnerKeyWrite::Written => Ok(SessionOwnerKey::Written(owner)),
        OwnerKeyWrite::AlreadyThere => {
            owner_key(network, directories, filesystem).map(SessionOwnerKey::Found)
        }
    }
}

/// Every network with a configuration file, in name order, none when their directory does not exist.
pub fn configured_networks(
    directories: &KeptDirectories,
    filesystem: &impl CardRegistryReader,
) -> Result<Vec<Handle>, Failure> {
    let networks_directory = directories.networks_directory();
    let entries = match filesystem.read_directory(&networks_directory) {
        Ok(entries) => entries,
        Err(source) if source.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(source) => return Err(io_failure(&networks_directory)(source)),
    };
    Ok(in_name_order(
        entries
            .iter()
            .filter_map(|entry| network_configured_by(entry, directories))
            .collect(),
    ))
}

/// The networks in the order of their names.
fn in_name_order(mut networks: Vec<Handle>) -> Vec<Handle> {
    networks.sort_by(|first, second| first.as_str().cmp(second.as_str()));
    networks
}

/// The network whose configuration file the path is, none for any other file.
fn network_configured_by(path: &Path, directories: &KeptDirectories) -> Option<Handle> {
    let network: Handle = path.file_stem()?.to_str()?.parse().ok()?;
    (directories.network_config_file(&network) == path).then_some(network)
}

/// Runs one network command, writing its result to `result` and its run record to `record`.
fn run_command(
    command: JudgedCommand<'_>,
    sources: &NetworkSources<'_>,
    filesystem: &impl NetworkFilesystem,
    fill_from_secure_source: impl FnMut(&mut [u8; KEY_LEN]),
    who_answers: &WhoAnswers<'_>,
    result: &mut impl Write,
    record: &mut impl Write,
) -> Result<(), Failure> {
    let directories = sources.directories;
    match command {
        JudgedCommand::Create { to_create, alone } => {
            create_network(
                &to_create,
                &alone,
                directories,
                filesystem,
                fill_from_secure_source,
            )?;
            write_network_created_line(record, &to_create)
        }
        JudgedCommand::AddHost {
            network,
            host_line,
            alone,
            now,
        } => add_host(
            network,
            host_line,
            &alone,
            directories,
            filesystem,
            now,
            record,
        ),
        JudgedCommand::RemoveHost(gone) => {
            gone.take_out(directories, filesystem, who_answers, record)
        }
        JudgedCommand::ShowInvitation { network } => {
            show_invitation(network, directories, filesystem, result)
        }
        JudgedCommand::ShowOwnerKey { network } => {
            show_owner_key(network, directories, filesystem, result, record)
        }
        JudgedCommand::Certify { network, host_line } => {
            certify_host(network, host_line, directories, filesystem, result)
        }
        JudgedCommand::Join { to_join, alone } => {
            join_network(&to_join, &alone, sources, filesystem, record)
        }
        JudgedCommand::PrepareHost {
            network,
            domain,
            alone,
            now,
        } => {
            let (setup, added) = add_prepared_host(
                network,
                domain,
                alone,
                sources,
                filesystem,
                fill_from_secure_source,
                now,
            )?;
            let left_to_do = left_to_do_for(network, &setup, added.as_ref());
            write_setup_line(&setup, added, filesystem, result)?;
            record_prepared_host(network, domain, &left_to_do, record)
        }
    }
}

/// A network whose name no file here has, neither its own nor its owner key.
pub struct NetworkToCreate<'typed> {
    network: &'typed Handle,
    change: ChangeForTheUnnamed,
}

impl<'typed> NetworkToCreate<'typed> {
    /// Refuses the name where the network's file stands, or its owner key alone, and makes nothing.
    fn looked_for(
        network: &'typed Handle,
        directories: &KeptDirectories,
        filesystem: &(impl NetworkFilesystem + CardRegistryReader),
    ) -> Result<Self, Failure> {
        refuse_existing_network(
            filesystem,
            network,
            &directories.network_config_file(network),
        )?;
        let owner_key_file = directories.owner_key_file(network);
        if filesystem
            .path_exists(&owner_key_file)
            .map_err(io_failure(&owner_key_file))?
        {
            return Err(owner_key_alone(network, owner_key_file));
        }
        refuse_a_link_to_nothing(&owner_key_file, filesystem)?;
        let standing = configured_networks(directories, filesystem)?;
        Ok(Self {
            network,
            change: ChangeForTheUnnamed::by(network, standing),
        })
    }
}

/// Creates the owner key and the configuration of a new network, removing the owner key when the configuration cannot be written, unless a session completed the network with it.
fn create_network(
    NetworkToCreate { network, .. }: &NetworkToCreate<'_>,
    alone: &LockedDirectory,
    directories: &KeptDirectories,
    filesystem: &impl NetworkFilesystem,
    mut fill_from_secure_source: impl FnMut(&mut [u8; KEY_LEN]),
) -> Result<(), Failure> {
    let config_file = directories.network_config_file(network);
    let owner_key_file = directories.owner_key_file(network);
    let owner = generate_secret_key(&mut fill_from_secure_source);
    match write_owner_key(network, &owner, alone, directories, filesystem)? {
        OwnerKeyWrite::Written => {}
        OwnerKeyWrite::AlreadyThere => {
            refuse_existing_network(filesystem, network, &config_file)?;
            return Err(owner_key_alone(network, owner_key_file));
        }
    }
    write_new_network_config(
        network,
        &owner,
        alone,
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
            write_owner_key(network, &owner, alone, directories, filesystem)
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
    alone: &LockedDirectory,
    directories: &KeptDirectories,
    filesystem: &impl NetworkFilesystem,
) -> Result<OwnerKeyWrite, Failure> {
    match write_new_owner_only_file(
        filesystem,
        alone,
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
pub fn names_owner(
    config_file: &Path,
    owner: &SecretKey,
    filesystem: &impl NetworkFilesystem,
) -> Option<bool> {
    network_read(config_file, filesystem)
        .ok()
        .map(|config| is_owned_by(&config, owner))
}

/// Whether the network names this owner.
fn is_owned_by(config: &NetworkConfig, owner: &SecretKey) -> bool {
    config.owner == render_public_key(&owner.public())
}

/// Refuses an owner key, by the file or the variable it was read from, that is not the one the network names.
pub fn require_owner_of(
    network: &Handle,
    config: &NetworkConfig,
    owner: &SecretKey,
    origin: OwnerKeyOrigin,
) -> Result<(), Failure> {
    if is_owned_by(config, owner) {
        Ok(())
    } else {
        Err(Failure::OwnerKeyOfAnotherNetwork {
            network: network.clone(),
            origin,
        })
    }
}

/// The owner key kept here of the network, refused where the network's file stands and names another or cannot tell.
fn owner_key_of_the_network(
    network: &Handle,
    directories: &KeptDirectories,
    filesystem: &impl NetworkFilesystem,
) -> Result<SecretKey, Failure> {
    let owner = owner_key(network, directories, filesystem)?;
    match load_configured_network(network, directories, filesystem) {
        Ok((_config_file, config)) => {
            let origin = OwnerKeyOrigin::File(directories.owner_key_file(network));
            require_owner_of(network, &config, &owner, origin)?;
        }
        Err(Failure::NetworkNotConfigured { .. }) => {}
        Err(refusal) => return Err(refusal),
    }
    Ok(owner)
}

/// Writes the configuration of a new network of the owner with a fresh secret and no host, whole, refusing a network that has one.
fn write_new_network_config(
    network: &Handle,
    owner: &SecretKey,
    alone: &LockedDirectory,
    config_file: &Path,
    filesystem: &impl NetworkFilesystem,
    fill_from_secure_source: impl FnMut(&mut [u8; KEY_LEN]),
) -> Result<(), Failure> {
    let text = new_network_text(&owner.public(), config_file, fill_from_secure_source)?;
    write_new_owner_only_file(
        filesystem,
        alone,
        network,
        config_file,
        StandingFile::Configuration,
        &text,
    )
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

/// Refuses a name of a configuration file that is taken, by a network that already exists or by a link to nothing.
fn refuse_existing_network(
    filesystem: &impl NetworkFilesystem,
    network: &Handle,
    path: &Path,
) -> Result<(), Failure> {
    if filesystem.path_exists(path).map_err(io_failure(path))? {
        Err(Failure::NetworkAlreadyExists {
            network: network.clone(),
            standing: StandingFile::Configuration(path.to_owned()),
            left_behind: None,
        })
    } else {
        refuse_a_link_to_nothing(path, filesystem)
    }
}

/// Refuses the name of a file of a network that a link has whose file is not there.
pub fn refuse_a_link_to_nothing(
    path: &Path,
    filesystem: &impl NetworkFilesystem,
) -> Result<(), Failure> {
    LinkToNothing::at(path, filesystem).map_or(Ok(()), |link| Err(Failure::LinkedToNothing(link)))
}

/// The refusal of a network that has no file here, only its owner key.
fn owner_key_alone(network: &Handle, owner_key_file: PathBuf) -> Failure {
    Failure::NetworkAlreadyExists {
        network: network.clone(),
        standing: StandingFile::OwnerKeyAlone(owner_key_file),
        left_behind: None,
    }
}

/// Writes a new owner-only file while the lock on the networks' directory is held, an existing one being the standing file told, of a network that already exists.
fn write_new_owner_only_file(
    filesystem: &impl NetworkFilesystem,
    _alone: &LockedDirectory,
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
                    left_behind: LeftBehind::carried_by(source),
                }
            } else {
                io_failure(path)(source)
            }
        })
}

/// Turns an I/O error into the failure naming the path.
pub fn io_failure(path: &Path) -> impl FnOnce(io::Error) -> Failure {
    |source| Failure::Io {
        path: path.to_owned(),
        source,
    }
}

/// The network that an invitation joins here, whose name no file here has.
pub struct NetworkToJoin {
    network: Handle,
    config: NetworkConfig,
    removed: RemovedHosts,
    change: ChangeForTheUnnamed,
}

impl NetworkToJoin {
    /// The network of the invitation, refused where one of its name already exists here, where nobody can join by the invitation and where every host it names was removed here.
    fn looked_for(
        invitation: &Invitation,
        directories: &KeptDirectories,
        filesystem: &(impl NetworkFilesystem + CardRegistryReader),
    ) -> Result<Self, Failure> {
        let network = invited_network(invitation)?;
        let config_file = directories.network_config_file(&network);
        refuse_existing_network(filesystem, &network, &config_file)?;
        let config = configuration_of_invitation(invitation)?;
        config.validate(Path::new(THE_INVITATION))?;
        let removed = RemovedHosts::of_network(&network, directories, filesystem)?;
        let left = removed.left_out_of(&config);
        if removed
            .require_a_host_left(&left.hosts, &config.hosts)
            .is_err()
        {
            return Err(Failure::EveryInvitedHostRemoved {
                list: directories.removed_hosts_file(&network),
                network,
            });
        }
        let standing = configured_networks(directories, filesystem)?;
        Ok(Self {
            change: ChangeForTheUnnamed::by(&network, standing),
            network,
            config,
            removed,
        })
    }
}

/// Writes the configuration of the invitation's network and tells, where another stood here and no invitation is in the environment, what that changes for a session for which nobody names a network.
fn join_network(
    NetworkToJoin {
        network,
        config,
        removed,
        change,
    }: &NetworkToJoin,
    alone: &LockedDirectory,
    sources: &NetworkSources<'_>,
    filesystem: &impl NetworkFilesystem,
    record: &mut impl Write,
) -> Result<(), Failure> {
    let config_file = sources.directories.network_config_file(network);
    write_new_network_file(network, config, removed, alone, &config_file, filesystem)?;
    let is_told = sources.handed.invitation.is_none()
        && !matches!(change, ChangeForTheUnnamed::ServesTheFirst);
    if is_told {
        write_network_joined_line(record, network, change)
    } else {
        Ok(())
    }
}

/// Writes the line telling that the network was joined and what that changes for a session for which nobody names one.
fn write_network_joined_line(
    record: &mut impl Write,
    network: &Handle,
    change: &ChangeForTheUnnamed,
) -> Result<(), Failure> {
    writeln!(
        record,
        "joined network {}{}",
        network.as_str(),
        change.told_of(network)
    )
    .map_err(Failure::Output)
}

/// Writes the configuration whole, without the removed hosts, as the file of a network that has none here.
fn write_new_network_file(
    network: &Handle,
    config: &NetworkConfig,
    removed: &RemovedHosts,
    alone: &LockedDirectory,
    config_file: &Path,
    filesystem: &impl NetworkFilesystem,
) -> Result<(), Failure> {
    let text = removed.left_out_of(config).validated_text(config_file)?;
    write_new_owner_only_file(
        filesystem,
        alone,
        network,
        config_file,
        StandingFile::Configuration,
        &text,
    )
}

/// Adds the host as configured to the network's configuration, removed at its domain no longer, and rewrites it, saying so when it is the network's first or a named host took another relay.
fn add_host(
    network: &Handle,
    host_line: &HostAddr,
    alone: &LockedDirectory,
    directories: &KeptDirectories,
    filesystem: &impl NetworkFilesystem,
    now: UnixSeconds,
    record: &mut impl Write,
) -> Result<(), Failure> {
    let (config_file, mut config) = load_configured_network(network, directories, filesystem)?;
    let added = configured_host(host_line)?;
    let removed = RemovedHosts::of_network(network, directories, filesystem)?.without(&added);
    let is_first_host = config.hosts.is_empty();
    let change = record_host(&mut config, added, now);
    rewrite(
        &config,
        &removed,
        alone,
        filesystem,
        &config_file,
        now,
        COMMAND_LOCK_WAIT,
    )?;
    match change {
        RelayChange::Replaced => write_relay_replaced_line(record, network, host_line),
        RelayChange::NotReplaced if is_first_host => write_first_host_line(record, network),
        RelayChange::NotReplaced => Ok(()),
    }
}

/// What the running sessions of a network must do to reach its first host, after the words that name the network.
#[must_use]
pub fn told_of_the_first_host(network_named: &str) -> String {
    format!(
        "{network_named} this is its first host, so every running session of the network must be started again to reach it"
    )
}

/// Writes the line telling that the network was created here, what that changes for a session for which nobody names one, and that it names no host yet.
fn write_network_created_line(
    record: &mut impl Write,
    NetworkToCreate { network, change }: &NetworkToCreate<'_>,
) -> Result<(), Failure> {
    writeln!(
        record,
        "created network {network}{}. For sessions elsewhere, set up a host first; then {network} has an invitation",
        change.told_of(network),
        network = network.as_str()
    )
    .map_err(Failure::Output)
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
    directories: &KeptDirectories,
    filesystem: &impl NetworkFilesystem,
    result: &mut impl Write,
) -> Result<(), Failure> {
    let (config_file, config) = load_configured_network(network, directories, filesystem)?;
    let removed = RemovedHosts::of_network(network, directories, filesystem)?;
    let line = invitation_line(network, &config, &removed, &config_file)?;
    writeln!(result, "{line}").map_err(Failure::Output)
}

/// Writes the owner key's line to `result` and what it is to `record`, refusing a key that is not the network's where its file stands to tell.
fn show_owner_key(
    network: &Handle,
    directories: &KeptDirectories,
    filesystem: &impl NetworkFilesystem,
    result: &mut impl Write,
    record: &mut impl Write,
) -> Result<(), Failure> {
    let owner = owner_key_of_the_network(network, directories, filesystem)?;
    writeln!(result, "{}", owner_line_of(&owner)).map_err(Failure::Output)?;
    writeln!(
        record,
        "the line on standard output is the owner key of network {}: whoever reads it can add a relay to the network, so keep it where you keep passwords",
        network.as_str()
    )
    .map_err(Failure::Output)
}

/// Reads the network's configuration, a missing file being a network not configured.
pub fn load_configured_network(
    network: &Handle,
    directories: &KeptDirectories,
    filesystem: &impl NetworkFilesystem,
) -> Result<(PathBuf, NetworkConfig), Failure> {
    let config_file = directories.network_config_file(network);
    match network_read(&config_file, filesystem) {
        Ok(config) => Ok((config_file, config)),
        Err(NetworkFileError::Read { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
            Err(not_configured(network))
        }
        Err(refusal) => Err(refusal.into()),
    }
}

/// The one line that invites to the network of the configuration, refused where that names no host but removed ones.
fn invitation_line(
    network: &Handle,
    config: &NetworkConfig,
    removed: &RemovedHosts,
    config_file: &Path,
) -> Result<String, Failure> {
    let invitation = invitation_of_its_hosts(network, config, removed, config_file)?;
    if invitation.hosts.is_empty() {
        return Err(Failure::NetworkHasNoHost {
            network: network.clone(),
        });
    }
    render_invitation(&invitation).map_err(Failure::Invitation)
}

/// What the configuration says of its network in an invitation's shape, with however many hosts it names but for the removed ones.
pub fn invitation_of_its_hosts(
    network: &Handle,
    config: &NetworkConfig,
    removed: &RemovedHosts,
    config_file: &Path,
) -> Result<Invitation, Failure> {
    let secret = parse_network_secret(&config.secret)
        .map_err(key_of_no_use(config_file, StoredKey::Secret))?;
    let owner =
        parse_public_key(&config.owner).map_err(key_of_no_use(config_file, StoredKey::Owner))?;
    let hosts = config
        .hosts
        .iter()
        .enumerate()
        .filter(|(_index_in_hosts, host)| !removed.holds(host))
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
    let id = public_key_of_host(host).map_err(key_of_no_use(config_file, StoredKey::HostId))?;
    let relay = wire::WireRelayUrl::try_from(host.relay.clone())
        .map_err(|_over_limit| relay_of_no_use(index_in_hosts, config_file))?;
    Ok(HostAddr {
        v: Version::CURRENT,
        id: wire::WirePublicKey::from(id),
        relay,
    })
}

/// The refusal of the host of the configuration whose relay is none that a host has.
pub fn relay_of_no_use(index_in_hosts: usize, config_file: &Path) -> ConfigError {
    ConfigError::InvalidHost {
        path: config_file.to_owned(),
        entry: index_in_hosts.saturating_add(1),
        field: HOST_RELAY_FIELD,
        accepted: AcceptedValue::RelayUrl,
    }
}

/// Writes the certificate the owner key makes for the host to `result`, refusing a key that is not the network's where its file stands to tell.
fn certify_host(
    network: &Handle,
    host_line: &HostAddr,
    directories: &KeptDirectories,
    filesystem: &impl NetworkFilesystem,
    result: &mut impl Write,
) -> Result<(), Failure> {
    let owner = owner_key_of_the_network(network, directories, filesystem)?;
    let host = host_public_key(host_line)?;
    let certificate = sign_host_certificate(&owner, &host);
    writeln!(result, "{}", render_host_certificate(&certificate)).map_err(Failure::Output)
}

/// The network's owner key from its file, refusing a machine that holds none, a link to nothing and a file that holds no key.
pub fn owner_key(
    network: &Handle,
    directories: &KeptDirectories,
    filesystem: &impl NetworkFilesystem,
) -> Result<SecretKey, Failure> {
    let owner_key_file = directories.owner_key_file(network);
    let owner_key_text = match filesystem.read_text(&owner_key_file) {
        Ok(text) => text,
        Err(absent) if absent.kind() == io::ErrorKind::NotFound => {
            refuse_a_link_to_nothing(&owner_key_file, filesystem)?;
            return Err(Failure::NoOwnerKey {
                network: network.clone(),
            });
        }
        Err(source) => return Err(io_failure(&owner_key_file)(source)),
    };
    parse_secret_key(&owner_key_text).map_err(|source| Failure::OwnerKeyUnreadable {
        path: owner_key_file,
        source,
    })
}

#[cfg(test)]
mod tests;
