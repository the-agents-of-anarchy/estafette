//! The making of a new host: its key certified, itself added to the network's file, and the one line it starts from written out.

use std::fmt;
use std::io::{self, Write};
use std::path::PathBuf;

use estafette::cli::guide::{GUIDE_ADDRESS, GUIDE_SECTION_ON_A_SECOND_MACHINE, as_the_guide_shows};
use estafette::cli::host_setup::{
    HOST_SETUP_VARIABLE, LOSS_OF_AN_UNRECORDED_LINE, keeping_a_setup_line,
};
use estafette::cli::infra::{RelayDomain, RelayDomainRefused, parse_relay_domain};
use estafette::cli::lines::{add_host_command, remove_host_command};
use estafette::config::{Host, NetworkConfig, host_relay_url};
use estafette::crypto::{HostKeySeed, KEY_LEN, sign_host_certificate};
use estafette::handle::Handle;
use estafette::invite::render_with_prefix;
use estafette::keys::generate_secret_key;
use estafette::wire::{HostSetup, SignatureBytes, WirePublicKey};
use estafette_trace::{INVITATION_VARIABLE, OWNER_KEY_VARIABLE, SETUP_LINE_PREFIX};
use iroh::RelayUrl;

use crate::free_directory::LockedDirectory;
use crate::handed::{HandedNetwork, NetworkSources, handed_network, handed_owner_key};
use crate::network_commands::{
    Failure, NetworkFilesystem, invitation_of_its_hosts, not_configured, require_owner_of,
    told_of_the_first_host,
};
use crate::network_file::{
    COMMAND_LOCK_WAIT, NetworkFileError, NetworkIdentity, UnixSeconds, rewrite,
};
use crate::removed_hosts::RemovedHosts;

/// Where the setup line of a prepared host goes.
fn place_of_a_setup_line() -> String {
    format!("where the host is to start, {}", as_the_guide_shows())
}

/// The long help of the prepare-host command.
pub fn prepare_host_long_about() -> String {
    format!(
        "Make a new host and add it to a network.\n\nReads: the network configuration file and the owner key file, and where one is missing the variable that stands for it: {INVITATION_VARIABLE} holds the invitation and {OWNER_KEY_VARIABLE} the line `network show-owner-key` prints. A file that stands wins. The line names no host that {} took out here.\nProduces: the configuration file, where one stands, rewritten with the host, whose relay is https://<domain>/, and one line on stdout, the setup line; the run record on stderr. When the line cannot be written, the host is taken out of the file again. The host's key is written nowhere on this machine.\nWhoever reads the line is the host and holds the network's secret. It is shown once. Put it in {HOST_SETUP_VARIABLE} {}, and {}.\nRefuses: a network with neither a configuration file here nor an invitation; a network with neither an owner key file here nor an owner key line; a variable that cannot be read or differs from its file; an owner key that is not the network's; a domain whose relay the network's file already names; a domain that ends in a dot. A domain {RelayDomainRefused}.",
        remove_host_command("<network>", "<domain>"),
        place_of_a_setup_line(),
        keeping_a_setup_line()
    )
}

/// A host added to the network's file whose setup line is yet to be written out.
pub struct AddedHost {
    config_file: PathBuf,
    network_of_file: NetworkIdentity,
    /// The hosts that this rewriting too leaves out.
    removed: RemovedHosts,
    /// The lock under which it was added, and under which it is taken out again.
    alone: LockedDirectory,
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
    fn remove_from_the_file(
        &self,
        filesystem: &impl NetworkFilesystem,
    ) -> Result<(), NetworkFileError> {
        self.network_of_file
            .replace_standing_file(
                &self.alone,
                filesystem,
                &self.config_file,
                COMMAND_LOCK_WAIT,
                &self.removed,
                |standing| {
                    let mut hosts = standing.hosts.clone();
                    hosts.retain(|host| host.id != self.id);
                    Ok(Some(hosts))
                },
            )
            .map(drop)
    }
}

/// A host whose setup line was never written and which the network's file still names.
#[derive(Debug)]
pub struct KeptHost {
    pub relay: RelayUrl,
    pub config_file: PathBuf,
    pub refusal: NetworkFileError,
}

/// Writes the setup line to `result`, taking the added host out of the network's file when the line cannot be written.
pub fn write_setup_line(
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

/// What is left to do once a prepared host serves, by where the network's file names it.
pub enum LeftToDo {
    /// The file here names it alone, and the guide has the steps to a second machine.
    StepsToASecondMachine,
    /// The file here names it beside others, through which running members learn of it.
    Nothing,
    /// No file here names it, so the machine that made the network must add it.
    AddItWhereTheNetworkWasMade { adding_command: String },
}

impl LeftToDo {
    /// What ends the line on a prepared host, from the period after its last sentence, empty where nothing is left.
    fn as_line_end(&self, network: &Handle) -> String {
        match self {
            Self::Nothing => String::new(),
            Self::StepsToASecondMachine => {
                format!(
                    ". {}. What is left to do once it serves: {GUIDE_ADDRESS}{GUIDE_SECTION_ON_A_SECOND_MACHINE}",
                    told_of_the_first_host(&format!("For network {},", network.as_str()))
                )
            }
            Self::AddItWhereTheNetworkWasMade { adding_command } => format!(
                ". Nothing here records this host, so {LOSS_OF_AN_UNRECORDED_LINE}. Once it serves, run `{adding_command}` where the network was made, with the line that this host prints at its start, and then print the invitation there, since the one from before does not name this host"
            ),
        }
    }
}

/// What is left to do for the host of the setup line, which the network's file here names where it was added.
pub fn left_to_do_for(network: &Handle, setup: &HostSetup, added: Option<&AddedHost>) -> LeftToDo {
    if added.is_none() {
        LeftToDo::AddItWhereTheNetworkWasMade {
            adding_command: add_host_command(network),
        }
    } else if setup.hosts.is_empty() {
        LeftToDo::StepsToASecondMachine
    } else {
        LeftToDo::Nothing
    }
}

/// Writes to the run record who the setup line makes a host, where the line goes and what is left to do.
pub fn record_prepared_host(
    network: &Handle,
    domain: &RelayDomain,
    left_to_do: &LeftToDo,
    record: &mut impl Write,
) -> Result<(), Failure> {
    writeln!(
        record,
        "prepared a host of network {} at {}. The line on standard output is shown once: put it in {HOST_SETUP_VARIABLE} {}, and keep a copy where you keep passwords, since whoever reads it is that host and holds the network's secret{}",
        network.as_str(),
        domain.url(),
        place_of_a_setup_line(),
        left_to_do.as_line_end(network)
    )
    .map_err(Failure::Output)
}

/// Why the domain of a new host is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewHostDomainRefused {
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
pub fn parse_new_host_domain(text: &str) -> Result<RelayDomain, NewHostDomainRefused> {
    if text.ends_with('.') {
        return Err(NewHostDomainRefused::EndsInADot);
    }
    parse_relay_domain(text).map_err(NewHostDomainRefused::NoRelayDomain)
}

/// Makes a key for a new host of the domain and certifies it with the owner key, adding the host to the network's file where one stands, and returns what the host starts from and the host as added.
pub fn add_prepared_host(
    network: &Handle,
    domain: &RelayDomain,
    alone: Option<LockedDirectory>,
    sources: &NetworkSources<'_>,
    filesystem: &impl NetworkFilesystem,
    fill_from_secure_source: impl FnMut(&mut [u8; KEY_LEN]),
    now: UnixSeconds,
) -> Result<(HostSetup, Option<AddedHost>), Failure> {
    let directories = sources.directories;
    let HandedNetwork {
        config_file,
        config,
        stands,
    } = handed_network(
        network,
        directories,
        filesystem,
        sources.handed.invitation.as_ref(),
    )?;
    let removed = RemovedHosts::of_network(network, directories, filesystem)?;
    let mut config = removed.left_out_of(&config);
    refuse_named_relay(network, &config, domain)?;
    let (owner, origin) = handed_owner_key(
        network,
        directories,
        filesystem,
        sources.handed.owner_key.as_deref(),
    )?;
    let mut others = invitation_of_its_hosts(network, &config, &removed, &config_file)?;
    require_owner_of(network, &config, &owner, origin)?;
    let key = generate_secret_key(fill_from_secure_source);
    let added = if stands {
        let alone = alone.ok_or_else(|| not_configured(network))?;
        let id = WirePublicKey::from(key.public());
        config.hosts.push(Host::configured(id, domain.wire_url()));
        let saved = rewrite(
            &config,
            &removed,
            &alone,
            filesystem,
            &config_file,
            now,
            COMMAND_LOCK_WAIT,
        )?;
        others
            .hosts
            .retain(|other| saved.hosts.iter().any(|kept| kept.id == other.id));
        Some(AddedHost {
            config_file,
            network_of_file: NetworkIdentity::of(&saved),
            removed,
            alone,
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
