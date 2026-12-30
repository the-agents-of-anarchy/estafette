use std::fmt;
use std::io::{self, Write};
use std::net::IpAddr;
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};

use clap::Subcommand;
use iroh::{PublicKey, RelayUrl, SecretKey, Signature};

use super::debug::DebugArgs;
use super::handed::{
    HandedNetwork, INVITATION_VARIABLE, NetworkSources, OWNER_KEY_VARIABLE, handed_network,
    handed_owner_key,
};
use super::infra::{
    BEHIND_PROXY_SUMMARY, CERTIFYING_PLACE, DOMAIN_PLACEHOLDER, InfrastructureCommand,
    NETWORK_PLACEHOLDER, RUN_INFRASTRUCTURE_COMMAND, RelayDomain, RelayDomainRefused,
    behind_proxy_long_help, parse_relay_domain, proxy_port_parser, start_from_the_hosts_files,
};
use super::keeper::NetworkFrom;
use super::lines::add_host_command;
use super::network::{
    Failure, GUIDE_ADDRESS, NetworkCommandError, NetworkFilesystem, as_the_guide_shows,
    configured_host, create_parent_directory, giving_a_network_up, invitation_naming_every_host,
    io_failure, left_behind_of,
};
use crate::config::{
    COMMAND_LOCK_WAIT, ConfigError, Host, NetworkConfig, NetworkIdentity, host_relay_url,
};
use crate::crypto::{
    HostKeySeed, KEY_LEN, parse_host_certificate, render_host_certificate, sign_host_certificate,
    verify_host_certificate,
};
use crate::dirs::{Directories, host_certificate_file_name, host_key_file_name};
use crate::event::{
    LOSS_OF_AN_UNRECORDED_LINE, LeftToDo, ProcessEvent, RunRecord, write_run_record,
};
use crate::handle::Handle;
use crate::invite::{InviteError, parse_with_prefix, render_with_prefix};
use crate::keys::{
    generate_secret_key, parse_secret_key, render_network_secret, render_public_key,
    render_secret_key,
};
use crate::program::Program;
use crate::wire::{HostSetup, SignatureBytes, WirePublicKey};
pub use estafette_trace::HOST_SETUP_VARIABLE;
use estafette_trace::SETUP_LINE_PREFIX;

/// The name the command line parses the new host's command by and its trace writes.
pub const RUN_PREPARED_HOST_COMMAND: &str = "run-prepared-host";

const RUN_PREPARED_HOST_ABOUT: &str = "Run the host that prepare-host made, from its setup line";

/// The new host's command of the operator command line.
#[derive(Debug, Clone, Subcommand)]
pub enum PreparedHostCommand {
    #[command(name = RUN_PREPARED_HOST_COMMAND, about = RUN_PREPARED_HOST_ABOUT, long_about = run_prepared_host_long_about())]
    RunPreparedHost {
        /// The IP address the embedded relay binds, as run-infrastructure takes it
        bind_address: IpAddr,
        #[arg(long, value_name = "PORT", help = BEHIND_PROXY_SUMMARY, long_help = behind_proxy_long_help(), value_parser = proxy_port_parser())]
        behind_proxy: Option<NonZeroU16>,
        #[command(flatten)]
        debug: DebugArgs,
    },
}

/// Where the setup line of a prepared host goes, by the command that takes it where the program has a command for a host beside this one.
fn place_of_a_setup_line(program: Program) -> String {
    match program {
        Program::Estafette => {
            format!("wherever `{program} {RUN_PREPARED_HOST_COMMAND} <bind IP>` is to run")
        }
        Program::Keeper => format!("where the host is to start, {}", as_the_guide_shows()),
    }
}

/// What the help says of keeping a setup line and of what a lost one costs.
fn keeping_a_setup_line(program: Program) -> String {
    let started_by = match program {
        Program::Estafette => format!(", with {RUN_INFRASTRUCTURE_COMMAND}"),
        Program::Keeper => String::new(),
    };
    format!(
        "keep a copy where you keep passwords. Once the host has run, it also starts from its own files{started_by}. Where the network's file names the host, a lost line cannot be made again, and without those files the host needs another domain; where prepare-host ran without that file, {LOSS_OF_AN_UNRECORDED_LINE}"
    )
}

/// The long help of the run-prepared-host command.
fn run_prepared_host_long_about() -> String {
    format!(
        "Run the host that `network prepare-host` made, from its setup line, until interrupted.\n\nReads: the setup line in the environment variable {HOST_SETUP_VARIABLE}; the network configuration file, the host key and the host certificate, where they stand.\nProduces: those three files where none stand, readable by you alone, and then everything run-infrastructure produces for the line's network and domain; a standing network configuration file names this host at the line's domain from then on, and keeps every other host it names.\nWhoever reads the line is the host and holds the network's secret. It was shown once, by prepare-host, and goes in {HOST_SETUP_VARIABLE} where the host runs; {}.\nRefuses: a variable that is not set, or whose line does not decode, is of another version or holds a certificate that does not verify; a standing file that holds another secret, owner, key or certificate than the line, or a standing network file that cannot be read, writing nothing.",
        keeping_a_setup_line(Program::Estafette)
    )
}

/// The long help of the prepare-host command.
pub(super) fn prepare_host_long_about(program: Program) -> String {
    format!(
        "Make a new host and add it to a network.\n\nReads: the network configuration file and the owner key file, and where one is missing the variable that stands for it: {INVITATION_VARIABLE} holds the invitation and {OWNER_KEY_VARIABLE} the line `network show-owner-key` prints. A file that stands wins.\nProduces: the configuration file, where one stands, rewritten with the host, whose relay is https://<domain>/, and one line on stdout, the setup line; the run record on stderr. When the line cannot be written, the host is taken out of the file again. The host's key is written nowhere on this machine.\nWhoever reads the line is the host and holds the network's secret. It is shown once. Put it in {HOST_SETUP_VARIABLE} {}, and {}.\nRefuses: a network with neither a configuration file here nor an invitation; a network with neither an owner key file here nor an owner key line; a variable that cannot be read or differs from its file; an owner key that is not the network's; a domain whose relay the network's file already names; a domain that ends in a dot. A domain {RelayDomainRefused}.",
        place_of_a_setup_line(program),
        keeping_a_setup_line(program)
    )
}

/// A host added to the network's file whose setup line is yet to be written out.
pub(super) struct AddedHost {
    config_file: PathBuf,
    network_of_file: NetworkIdentity,
    id: WirePublicKey,
    relay: RelayUrl,
}

impl AddedHost {
    /// Takes the host out of the network's file and returns why its line was not written, naming the file when it still holds the host, or saying that no file of the network stands there.
    fn taken_back_after(
        self,
        unwritten: io::Error,
        filesystem: &impl NetworkFilesystem,
    ) -> Failure {
        match self.remove_from_the_file(filesystem) {
            Ok(()) => Failure::SetupLineNotWritten {
                source: unwritten,
                kept: None,
            },
            Err(refusal) if refusal.finds_no_own_file() => {
                Failure::SetupLineNotWrittenBesideNoOwnFile {
                    source: unwritten,
                    relay: self.relay,
                    refusal,
                }
            }
            Err(refusal) => Failure::SetupLineNotWritten {
                source: unwritten,
                kept: Some(KeptHost {
                    relay: self.relay,
                    config_file: self.config_file,
                    refusal,
                }),
            },
        }
    }

    /// Rewrites the network's file without the host.
    fn remove_from_the_file(&self, filesystem: &impl NetworkFilesystem) -> Result<(), ConfigError> {
        self.network_of_file
            .replace_standing_file(
                filesystem,
                &self.config_file,
                COMMAND_LOCK_WAIT,
                |standing| {
                    let mut hosts = standing.hosts.clone();
                    hosts.retain(|host| host.id != self.id);
                    Some(hosts)
                },
            )
            .map(drop)
    }
}

/// A host whose setup line was never written and which the network's file still names.
#[derive(Debug)]
pub(super) struct KeptHost {
    pub(super) relay: RelayUrl,
    pub(super) config_file: PathBuf,
    pub(super) refusal: ConfigError,
}

/// Writes the setup line to `result`, taking the added host out of the network's file when the line cannot be written.
pub(super) fn write_setup_line(
    setup: &HostSetup,
    added: Option<AddedHost>,
    filesystem: &impl NetworkFilesystem,
    result: &mut impl Write,
) -> Result<(), Failure> {
    render_with_prefix(SETUP_LINE_PREFIX, setup)
        .map_err(io::Error::other)
        .and_then(|line| writeln!(result, "{line}").and_then(|()| result.flush()))
        .map_err(|unwritten| match added {
            Some(added) => added.taken_back_after(unwritten, filesystem),
            None => Failure::SetupLineNotWritten {
                source: unwritten,
                kept: None,
            },
        })
}

/// What is left to do for the host of the setup line, which the network's file here names where it was added.
pub(super) fn left_to_do_for(
    program: Program,
    network: &Handle,
    setup: &HostSetup,
    added: Option<&AddedHost>,
) -> LeftToDo {
    if added.is_none() {
        LeftToDo::AddItWhereTheNetworkWasMade {
            adding_command: add_host_command(program, network),
        }
    } else if setup.hosts.is_empty() {
        LeftToDo::StepsToASecondMachine {
            guide: GUIDE_ADDRESS,
        }
    } else {
        LeftToDo::Nothing
    }
}

/// Writes to the run record who the setup line makes a host, where the line goes and what is left to do.
pub(super) fn record_prepared_host(
    program: Program,
    network: &Handle,
    domain: &RelayDomain,
    left_to_do: LeftToDo,
    record: &mut impl Write,
) -> Result<(), Failure> {
    write_run_record(
        record,
        &ProcessEvent::HostPrepared {
            network: network.clone(),
            relay: domain.url().clone(),
            variable: HOST_SETUP_VARIABLE,
            place: place_of_a_setup_line(program),
            left_to_do,
        }
        .into(),
    )
    .map_err(Failure::Output)
}

/// Why the domain of a new host is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NewHostDomainRefused {
    EndsInADot,
    NoRelayDomain(RelayDomainRefused),
}

impl fmt::Display for NewHostDomainRefused {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EndsInADot => formatter
                .write_str("must not end in a dot: the name with and without it is one host"),
            Self::NoRelayDomain(refusal) => write!(formatter, "{refusal}"),
        }
    }
}

impl std::error::Error for NewHostDomainRefused {}

/// Reads the domain of a new host: a relay domain that does not end in a dot.
pub(super) fn parse_new_host_domain(text: &str) -> Result<RelayDomain, NewHostDomainRefused> {
    if text.ends_with('.') {
        return Err(NewHostDomainRefused::EndsInADot);
    }
    parse_relay_domain(text).map_err(NewHostDomainRefused::NoRelayDomain)
}

/// Makes a key for a new host of the domain and certifies it with the owner key, adding the host to the network's file where one stands, and returns what the host starts from and the host as added.
pub(super) fn add_prepared_host(
    network: &Handle,
    domain: &RelayDomain,
    sources: &NetworkSources<'_>,
    filesystem: &impl NetworkFilesystem,
    fill_from_secure_source: impl FnMut(&mut [u8; KEY_LEN]),
    now_unix_seconds: u64,
) -> Result<(HostSetup, Option<AddedHost>), Failure> {
    let directories = sources.directories;
    let HandedNetwork {
        config_file,
        mut config,
        stands,
    } = handed_network(
        network,
        directories,
        filesystem,
        sources.handed.invitation.as_ref(),
    )?;
    refuse_named_relay(network, &config, domain)?;
    let (owner, origin) = handed_owner_key(
        network,
        directories,
        filesystem,
        sources.handed.owner_key.as_deref(),
    )?;
    let mut others = invitation_naming_every_host(network, &config, &config_file)?;
    if WirePublicKey::from(owner.public()) != others.owner {
        return Err(Failure::OwnerKeyOfAnotherNetwork {
            network: network.clone(),
            origin,
        });
    }
    let key = generate_secret_key(fill_from_secure_source);
    let added = if stands {
        let id = WirePublicKey::from(key.public());
        config.hosts.push(Host::configured(id, domain.wire_url()));
        let saved = config.rewrite(
            filesystem,
            &config_file,
            now_unix_seconds,
            COMMAND_LOCK_WAIT,
        )?;
        others
            .hosts
            .retain(|other| saved.hosts.iter().any(|kept| kept.id == other.id));
        Some(AddedHost {
            config_file,
            network_of_file: saved.identity(),
            id,
            relay: domain.url().clone(),
        })
    } else {
        None
    };
    let setup = HostSetup {
        v: others.v,
        network: others.network,
        secret: others.secret,
        owner: others.owner,
        hosts: others.hosts,
        domain: domain.name().to_owned(),
        key: HostKeySeed::from_bytes(key.to_bytes()),
        certificate: SignatureBytes(sign_host_certificate(&owner, &key.public()).to_bytes()),
    };
    Ok((setup, added))
}

/// Refuses a domain whose relay a host of the network already has.
fn refuse_named_relay(
    network: &Handle,
    config: &NetworkConfig,
    domain: &RelayDomain,
) -> Result<(), Failure> {
    let is_named = config
        .hosts
        .iter()
        .any(|host| host_relay_url(&host.relay).as_ref() == Some(domain.url()));
    if is_named {
        Err(Failure::RelayAlreadyNamed {
            network: network.clone(),
            domain: domain.clone(),
        })
    } else {
        Ok(())
    }
}

/// What a setup line gives the machine that is to be a host.
pub struct PreparedHost {
    network: Handle,
    domain: RelayDomain,
    config_without_this_host: NetworkConfig,
    key: SecretKey,
    certificate: Signature,
}

impl PreparedHost {
    /// This host as the network's file of every member names it.
    fn as_configured(&self) -> Host {
        Host::configured(
            WirePublicKey::from(self.key.public()),
            self.domain.wire_url(),
        )
    }

    /// The configuration a standing network file holds, refusing one of another secret or owner than the line's.
    fn own_network_in(&self, config_file: &Path, text: String) -> Result<NetworkConfig, Failure> {
        let standing = NetworkConfig::from_read(config_file, Ok(text))
            .map_err(Failure::StandingNetworkFileUnreadable)?;
        if standing.is_of_the_same_network_as(&self.config_without_this_host) {
            Ok(standing)
        } else {
            Err(Failure::BesideSetupLine(
                StandsBesideSetupLine::AnotherNetwork {
                    network: self.network.clone(),
                    config_file: config_file.to_owned(),
                },
            ))
        }
    }

    /// Refuses a standing file of a host whose text is another host's.
    fn require_own(&self, file: HostFile, path: &Path, text: &str) -> Result<(), Failure> {
        let is_own = match file {
            HostFile::Key => parse_secret_key(text)
                .is_ok_and(|standing| standing.to_bytes() == self.key.to_bytes()),
            HostFile::Certificate => parse_host_certificate(text) == Some(self.certificate),
        };
        if is_own {
            Ok(())
        } else {
            Err(Failure::BesideSetupLine(
                StandsBesideSetupLine::AnotherHost {
                    network: self.network.clone(),
                    differing: file,
                    path: path.to_owned(),
                },
            ))
        }
    }

    /// The command that runs this host once its files stand.
    #[must_use]
    pub fn into_infrastructure_command(
        self,
        bind_address: IpAddr,
        behind_proxy: Option<NonZeroU16>,
        debug: DebugArgs,
    ) -> InfrastructureCommand {
        InfrastructureCommand::RunInfrastructure {
            network: NetworkFrom::FilesHere(self.network),
            bind_address,
            domain: self.domain,
            behind_proxy,
            debug,
        }
    }
}

/// A field of a setup line whose value this program cannot use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupField {
    NetworkName,
    Domain,
    OwnerKey,
    OtherHosts,
}

impl fmt::Display for SetupField {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::NetworkName => "network name",
            Self::Domain => "domain",
            Self::OwnerKey => "owner key",
            Self::OtherHosts => "list of other hosts",
        })
    }
}

/// Why the value of the setup line's variable makes no host, saying how to make a line that does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupLineRefused {
    NotSet,
    NotDecoded(InviteError),
    UnusableField(SetupField),
    CertificateNotVerified,
}

impl SetupLineRefused {
    /// What to do with the line that was refused, none where the reason says it.
    const fn act(&self) -> Option<&'static str> {
        match self {
            Self::NotDecoded(InviteError::CutOrDamaged | InviteError::OfAnotherVersion) => None,
            Self::NotSet
            | Self::NotDecoded(
                InviteError::WrongPrefix { .. } | InviteError::NoHost | InviteError::Encode(_),
            )
            | Self::UnusableField(_)
            | Self::CertificateNotVerified => {
                Some("Put the whole setup line in it, from where you keep it")
            }
        }
    }
}

impl fmt::Display for SetupLineRefused {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotSet => write!(formatter, "{HOST_SETUP_VARIABLE} is not set")?,
            Self::NotDecoded(source) => write!(
                formatter,
                "{HOST_SETUP_VARIABLE} holds no setup line: {source}"
            )?,
            Self::UnusableField(field) => write!(
                formatter,
                "{HOST_SETUP_VARIABLE} holds a setup line whose {field} is not usable"
            )?,
            Self::CertificateNotVerified => write!(
                formatter,
                "{HOST_SETUP_VARIABLE} holds a setup line whose certificate does not verify"
            )?,
        }
        if let Some(act) = self.act() {
            write!(formatter, ". {act}")?;
        }
        write!(
            formatter,
            ". If it is lost, a host that has run starts from its own files, where it ran: {}. With neither line nor files, make a line for a domain that has had no host: {}, {CERTIFYING_PLACE}",
            start_from_the_hosts_files(NETWORK_PLACEHOLDER, DOMAIN_PLACEHOLDER),
            Program::Estafette.network_command(&format!(
                "prepare-host {NETWORK_PLACEHOLDER} {DOMAIN_PLACEHOLDER}"
            ))
        )
    }
}

impl std::error::Error for SetupLineRefused {}

/// The host that the setup line handed over makes of this machine.
///
/// # Errors
///
/// Returns [`SetupLineRefused`] for no value, a value that is no setup line of this version, and a certificate the line's owner did not sign for its key.
pub fn prepared_host_in(handed: Option<&str>) -> Result<PreparedHost, SetupLineRefused> {
    let line = handed.ok_or(SetupLineRefused::NotSet)?;
    let setup: HostSetup =
        parse_with_prefix(SETUP_LINE_PREFIX, line).map_err(SetupLineRefused::NotDecoded)?;
    let network = setup
        .network
        .parse()
        .map_err(|_refusal| SetupLineRefused::UnusableField(SetupField::NetworkName))?;
    let domain = parse_relay_domain(&setup.domain)
        .map_err(|_refusal| SetupLineRefused::UnusableField(SetupField::Domain))?;
    let owner = PublicKey::from_bytes(setup.owner.as_bytes())
        .map_err(|_refusal| SetupLineRefused::UnusableField(SetupField::OwnerKey))?;
    let hosts = setup
        .hosts
        .iter()
        .map(|host| {
            configured_host(host)
                .ok()
                .filter(|host| host_relay_url(&host.relay).is_some())
        })
        .collect::<Option<_>>()
        .ok_or(SetupLineRefused::UnusableField(SetupField::OtherHosts))?;
    let key = SecretKey::from_bytes(setup.key.as_bytes());
    let certificate = Signature::from_bytes(&setup.certificate.0);
    verify_host_certificate(&owner, &key.public(), &certificate)
        .map_err(|_mismatch| SetupLineRefused::CertificateNotVerified)?;
    Ok(PreparedHost {
        network,
        domain,
        config_without_this_host: NetworkConfig {
            secret: render_network_secret(&setup.secret),
            owner: render_public_key(&owner),
            hosts,
        },
        key,
        certificate,
    })
}

/// Writes the host key and the certificate at their places where none stand, and the network's file where none stands or the standing one does not name this host as it serves.
///
/// # Errors
///
/// Returns [`NetworkCommandError`] naming a standing file that holds another value than the line, in which case nothing is written, or a file that could not be read, or written where the host cannot start without it.
pub fn write_host_files(
    prepared: &PreparedHost,
    directories: &Directories,
    filesystem: &impl NetworkFilesystem,
    now_unix_seconds: u64,
    report: &RunRecord,
) -> Result<(), NetworkCommandError> {
    place_host_files(prepared, directories, filesystem, now_unix_seconds, report)
        .map_err(NetworkCommandError)
}

/// Judges every standing file by the line, and then writes what is missing, the key first since it decides which host this machine is.
fn place_host_files(
    prepared: &PreparedHost,
    directories: &Directories,
    filesystem: &impl NetworkFilesystem,
    now_unix_seconds: u64,
    report: &RunRecord,
) -> Result<(), Failure> {
    let network = &prepared.network;
    let config_file = directories.network_config_file(network);
    if let Some(text) = standing_text(&config_file, filesystem)? {
        prepared.own_network_in(&config_file, text)?;
    }
    let mut missing = Vec::new();
    for file in [HostFile::Key, HostFile::Certificate] {
        let path = file.path(network, directories);
        match standing_text(&path, filesystem)? {
            Some(text) => prepared.require_own(file, &path, &text)?,
            None => missing.push((file, path)),
        }
    }
    for (file, path) in missing {
        let contents = file.contents(prepared);
        if let Some(text) = write_unless_another_start_did(&path, &contents, filesystem)? {
            prepared.require_own(file, &path, &text)?;
        }
    }
    name_host_in_network_file(prepared, &config_file, filesystem, now_unix_seconds, report)
}

/// Makes the network's file name this host as it serves, writing a new file where none stands, leaving one that names it so, and telling the run record where a standing one does not take the change.
fn name_host_in_network_file(
    prepared: &PreparedHost,
    config_file: &Path,
    filesystem: &impl NetworkFilesystem,
    now_unix_seconds: u64,
    report: &RunRecord,
) -> Result<(), Failure> {
    let standing = if let Some(text) = standing_text(config_file, filesystem)? {
        Some(text)
    } else {
        let text = prepared
            .config_without_this_host
            .naming(prepared.as_configured(), now_unix_seconds)
            .validated_text(config_file)?;
        write_unless_another_start_did(config_file, &text, filesystem)?
    };
    let Some(standing) = standing else {
        return Ok(());
    };
    let standing = prepared.own_network_in(config_file, standing)?;
    let hosts_naming_this_host = |standing: &NetworkConfig| {
        standing.hosts_once_naming(prepared.as_configured(), now_unix_seconds)
    };
    if hosts_naming_this_host(&standing).is_some() {
        let named = prepared
            .config_without_this_host
            .identity()
            .replace_standing_file(
                filesystem,
                config_file,
                COMMAND_LOCK_WAIT,
                hosts_naming_this_host,
            );
        match named {
            Ok(_named) => {}
            Err(ConfigError::Write { path, source }) => {
                report(ProcessEvent::HostNotNamedInNetworkFile { path, source }.into());
            }
            Err(
                refusal @ (ConfigError::FileHeld { .. }
                | ConfigError::FileGone { .. }
                | ConfigError::FileOfAnotherNetwork { .. }
                | ConfigError::Read { .. }
                | ConfigError::OutOfReach { .. }
                | ConfigError::Malformed { .. }
                | ConfigError::Unserializable(_)
                | ConfigError::InvalidField { .. }
                | ConfigError::InvalidHost { .. }),
            ) => return Err(refusal.into()),
        }
    }
    Ok(())
}

/// Writes a new file readable by its owner alone, in a private directory, returning the text of the one that another start wrote there first, none where this start wrote its own.
fn write_unless_another_start_did(
    path: &Path,
    contents: &str,
    filesystem: &impl NetworkFilesystem,
) -> Result<Option<String>, Failure> {
    create_parent_directory(filesystem, path)?;
    match filesystem.create_new_owner_only_file(path, contents) {
        Ok(()) => Ok(None),
        Err(source) if source.kind() == io::ErrorKind::AlreadyExists => left_behind_of(source)
            .map_or_else(
                || {
                    filesystem
                        .read_text(path)
                        .map(Some)
                        .map_err(io_failure(path))
                },
                |left_behind| Err(io_failure(path)(io::Error::other(left_behind.sentence()))),
            ),
        Err(source) => Err(io_failure(path)(source)),
    }
}

/// Where a setup line starts whose place is taken here.
const WHERE_NOTHING_STANDS: &str = "on another server or with an empty volume";

/// What stands on this machine under the setup line's network name and is another than the line's.
#[derive(Debug)]
pub(super) enum StandsBesideSetupLine {
    AnotherNetwork {
        network: Handle,
        config_file: PathBuf,
    },
    AnotherHost {
        network: Handle,
        differing: HostFile,
        path: PathBuf,
    },
}

impl fmt::Display for StandsBesideSetupLine {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AnotherNetwork {
                network,
                config_file,
            } => write!(
                formatter,
                "network {} already stands here with another secret or owner than the setup line in {HOST_SETUP_VARIABLE}, so nothing was written: {} holds it. Start this line {WHERE_NOTHING_STANDS}. Or, to give that network up here, {}",
                network.as_str(),
                config_file.display(),
                giving_a_network_up(network, config_file.parent().unwrap_or(config_file))
            ),
            Self::AnotherHost {
                network,
                differing,
                path,
            } => write!(
                formatter,
                "a host of network {} already stands here: {} holds another {differing} than the setup line in {HOST_SETUP_VARIABLE}, so nothing was written. Start that host as it was started before, or this line {WHERE_NOTHING_STANDS}. Or, to give that host up, end it and move {} and {} out of `{}`. Keep the key: without it that host never comes back",
                network.as_str(),
                path.display(),
                host_key_file_name(network),
                host_certificate_file_name(network),
                path.parent().unwrap_or(path).display()
            ),
        }
    }
}

/// A file of a standing host that a setup line is compared with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HostFile {
    Key,
    Certificate,
}

impl fmt::Display for HostFile {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Key => "host key",
            Self::Certificate => "certificate",
        })
    }
}

impl HostFile {
    /// Where the file of the network's host stands.
    fn path(self, network: &Handle, directories: &Directories) -> PathBuf {
        match self {
            Self::Key => directories.infrastructure_key_file(network),
            Self::Certificate => directories.infrastructure_certificate_file(network),
        }
    }

    /// What the file of the prepared host holds.
    fn contents(self, prepared: &PreparedHost) -> String {
        match self {
            Self::Key => render_secret_key(&prepared.key),
            Self::Certificate => {
                format!("{}\n", render_host_certificate(&prepared.certificate))
            }
        }
    }
}

/// The text of the file at the path, none where no file stands.
fn standing_text(
    path: &Path,
    filesystem: &impl NetworkFilesystem,
) -> Result<Option<String>, Failure> {
    match filesystem.read_text(path) {
        Ok(text) => Ok(Some(text)),
        Err(source) if source.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(io_failure(path)(source)),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::OnceCell;

    use super::*;
    use crate::clock::{BlockingClock, ThreadClock};
    use crate::config::{OwnNetworkText, StandingNetworkFiles};
    use crate::crypto::NetworkSecret;
    use crate::dirs::scratch::scratch_environment;
    use crate::dirs::{CardsDirectoryOverride, DirectoryFilesystem, FileTextReader};
    use crate::program::ToldByAProgram;
    use crate::secret_leak_forms::{SECRET_DEBUG_CASES, text_forms_of};
    use crate::seeded_draws::Draws;
    use crate::wire::{HostAddr, Version, WireRelayUrl};
    use estafette_private_entry::{numbered_temporary_path, with_cleanup_outcome};

    /// A setup whose certificate the owner made for its key, naming one other host.
    fn certified_setup() -> HostSetup {
        let owner = SecretKey::from_bytes(&[1; KEY_LEN]);
        let key = SecretKey::from_bytes(&[2; KEY_LEN]);
        HostSetup {
            v: Version::CURRENT,
            network: "acme".to_owned(),
            secret: NetworkSecret::from_bytes([3; KEY_LEN]),
            owner: WirePublicKey::from(owner.public()),
            hosts: vec![HostAddr {
                v: Version::CURRENT,
                id: WirePublicKey::from(SecretKey::from_bytes(&[4; KEY_LEN]).public()),
                relay: WireRelayUrl::try_from("https://other.estafette.invalid/".to_owned())
                    .unwrap(),
            }],
            domain: "relay.estafette.invalid".to_owned(),
            key: HostKeySeed::from_bytes(key.to_bytes()),
            certificate: SignatureBytes(sign_host_certificate(&owner, &key.public()).to_bytes()),
        }
    }

    /// A disk with no file at the start, where each write of a new file ends as `write_new` says and a read finds the text that `written_meanwhile` holds by then.
    struct ContestedDisk<'a> {
        write_new: &'a dyn Fn(&Path) -> io::Result<()>,
        written_meanwhile: &'a OnceCell<String>,
    }

    impl DirectoryFilesystem for ContestedDisk<'_> {
        fn create_private_directory(&self, _path: &Path) -> io::Result<()> {
            Ok(())
        }

        fn user_id(&self) -> u32 {
            1000
        }

        fn whole_path(&self, path: &Path) -> io::Result<PathBuf> {
            Ok(path.to_path_buf())
        }
    }

    impl FileTextReader for ContestedDisk<'_> {
        fn read_text(&self, _path: &Path) -> io::Result<String> {
            self.written_meanwhile
                .get()
                .cloned()
                .ok_or_else(|| io::ErrorKind::NotFound.into())
        }

        fn path_exists(&self, _path: &Path) -> io::Result<bool> {
            Ok(self.written_meanwhile.get().is_some())
        }
    }

    impl StandingNetworkFiles for ContestedDisk<'_> {
        type Lock = ();

        fn lock_clock(&self) -> &dyn BlockingClock {
            &ThreadClock
        }

        fn try_lock_network_file(&self, _config_file: &Path) -> io::Result<Option<()>> {
            Ok(Some(()))
        }

        fn replace_file(
            &self,
            _path: &Path,
            _replacement: &OwnNetworkText,
            _locked: &(),
        ) -> io::Result<bool> {
            Err(io::ErrorKind::PermissionDenied.into())
        }
    }

    impl NetworkFilesystem for ContestedDisk<'_> {
        fn create_new_owner_only_file(&self, path: &Path, _contents: &str) -> io::Result<()> {
            (self.write_new)(path)
        }

        fn remove_file(&self, _path: &Path) -> io::Result<()> {
            Err(io::ErrorKind::PermissionDenied.into())
        }
    }

    /// The directories every disk here is asked for.
    fn directories() -> Directories {
        Directories::establish(
            scratch_environment(Path::new("/scratch")),
            &ContestedDisk {
                write_new: &|_path| Ok(()),
                written_meanwhile: &OnceCell::new(),
            },
            CardsDirectoryOverride::NotOffered,
        )
        .unwrap()
    }

    /// How a start from the certified setup's line is refused on the disk.
    fn refusal_on(disk: &ContestedDisk<'_>) -> String {
        let line = render_with_prefix(SETUP_LINE_PREFIX, &certified_setup()).unwrap();
        let prepared = prepared_host_in(Some(&line)).ok().unwrap();
        let unheard: RunRecord = std::sync::Arc::new(|_event| {});
        write_host_files(&prepared, &directories(), disk, 1, &unheard)
            .unwrap_err()
            .told_by(Program::Estafette)
            .to_string()
    }

    #[test]
    fn host_from_one_line_decision_6_a_start_that_leaves_a_temporary_file_beside_anothers_names_it()
    {
        let key_file = directories().infrastructure_key_file(&"acme".parse().unwrap());

        let refusal = refusal_on(&ContestedDisk {
            write_new: &|path| {
                Err(with_cleanup_outcome(
                    io::ErrorKind::AlreadyExists.into(),
                    &numbered_temporary_path(path, 0),
                    Err(io::ErrorKind::PermissionDenied.into()),
                ))
            },
            written_meanwhile: &OnceCell::new(),
        });

        assert_eq!(
            refusal,
            format!(
                "{}: {} was left behind: permission denied",
                key_file.display(),
                numbered_temporary_path(&key_file, 0).display()
            )
        );
    }

    #[test]
    fn host_from_one_line_decision_6_another_network_made_between_the_look_and_the_write_is_refused_and_not_rewritten()
     {
        let network: Handle = "acme".parse().unwrap();
        let config_file = directories().network_config_file(&network);
        let another_network = NetworkConfig {
            secret: render_network_secret(&NetworkSecret::from_bytes([9; KEY_LEN])),
            owner: render_public_key(&SecretKey::from_bytes(&[1; KEY_LEN]).public()),
            hosts: Vec::new(),
        }
        .validated_text(&config_file)
        .unwrap();
        let written_meanwhile = OnceCell::new();

        let refusal = refusal_on(&ContestedDisk {
            write_new: &|path| {
                if path == config_file {
                    written_meanwhile.set(another_network.clone()).unwrap();
                    Err(io::ErrorKind::AlreadyExists.into())
                } else {
                    Ok(())
                }
            },
            written_meanwhile: &written_meanwhile,
        });

        assert_eq!(
            refusal,
            StandsBesideSetupLine::AnotherNetwork {
                network,
                config_file,
            }
            .to_string()
        );
    }

    fn refusal_of(setup: &HostSetup) -> Option<SetupLineRefused> {
        let line = render_with_prefix(SETUP_LINE_PREFIX, setup).unwrap();
        prepared_host_in(Some(&line)).err()
    }

    #[test]
    fn host_from_one_line_decision_7_a_line_naming_an_owner_or_another_host_that_is_unusable_is_refused()
     {
        let not_a_point = WirePublicKey::from_bytes({
            let mut bytes = [0; KEY_LEN];
            bytes[0] = 2;
            bytes
        });
        let mut without_owner = certified_setup();
        without_owner.owner = not_a_point;
        let mut with_a_host_of_no_key = certified_setup();
        with_a_host_of_no_key.hosts[0].id = not_a_point;
        let mut with_a_host_over_http = certified_setup();
        with_a_host_over_http.hosts[0].relay =
            WireRelayUrl::try_from("http://other.estafette.invalid/".to_owned()).unwrap();

        assert_eq!(refusal_of(&certified_setup()), None);
        assert_eq!(
            refusal_of(&without_owner),
            Some(SetupLineRefused::UnusableField(SetupField::OwnerKey))
        );
        for setup in [with_a_host_of_no_key, with_a_host_over_http] {
            assert_eq!(
                refusal_of(&setup),
                Some(SetupLineRefused::UnusableField(SetupField::OtherHosts))
            );
        }
    }

    #[test]
    fn host_from_one_line_decision_3_the_debug_text_of_a_setup_prints_neither_the_secret_nor_the_key()
     {
        for seed in 0..SECRET_DEBUG_CASES {
            let mut draws = Draws::seeded(seed);
            let secret: [u8; KEY_LEN] = std::array::from_fn(|_| draws.byte());
            let key: [u8; KEY_LEN] = std::array::from_fn(|_| draws.byte());
            let setup = HostSetup {
                v: Version::CURRENT,
                network: "acme".to_owned(),
                secret: NetworkSecret::from_bytes(secret),
                owner: WirePublicKey::from_bytes([0; KEY_LEN]),
                hosts: Vec::new(),
                domain: "relay.estafette.invalid".to_owned(),
                key: HostKeySeed::from_bytes(key),
                certificate: SignatureBytes([0; Signature::LENGTH]),
            };

            let text = format!("{setup:?}");

            for form in [text_forms_of(&secret), text_forms_of(&key)].concat() {
                assert!(!text.contains(&form), "seed {seed}: {text}");
            }
        }
    }
}
