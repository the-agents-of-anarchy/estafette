//! The taking out of a host that is gone for good: found by what a person knows of it, written down as removed, and left out of the network's file.

use std::collections::BTreeSet;
use std::fmt;
use std::io::Write;
use std::path::Path;

use estafette::cli::handed_invitation::{prepare_host_command, show_invitation_command};
use estafette::cli::lines::{add_host_command, remove_host_command};
use estafette::config::{NetworkConfig, host_relay_url};
use estafette::handle::Handle;
use estafette::keys::{HEX_CHARS_PER_KEY, parse_public_key, render_key_bytes};
use estafette::wire::WirePublicKey;
use iroh::{EndpointAddr, TransportAddr};

use crate::free_directory::LockedDirectory;
use crate::host_answers::{HostsNotAsked, WhoAnswers};
use crate::kept_directories::KeptDirectories;
use crate::network_commands::{
    Failure, NetworkFilesystem, load_configured_network, relay_of_no_use,
};
use crate::network_file::{
    COMMAND_LOCK_WAIT, LEARNED_HOST_EXPIRY_DAYS, NetworkFileError, StoredKey, UnixSeconds,
    key_of_no_use, public_key_of_host, rewrite,
};
use crate::removed_hosts::{HostAtADomain, HostDomain, RemovedHosts};

/// What stands between two hosts that a sentence names.
const ITEM_SEPARATOR: &str = ", ";
/// How many hexadecimal digits a text of nothing else has at least where it is meant as an id and as no domain: half of an id's.
const DIGITS_OF_A_CUT_ID: usize = HEX_CHARS_PER_KEY / 2;

pub const REMOVE_HOST_ABOUT: &str = "Take a host that is gone for good out of a network";
pub const REMOVE_HOST_LONG_ABOUT: &str = "Take a host that is gone for good out of a network configured here.\n\nReads: the network configuration file and the list of the hosts taken out; where several hosts stand at the domain, it asks each whether it answers now.\nProduces: the list `<network>.removed-hosts` beside the configuration file, readable by you alone, with the host's id and domain, and the configuration file rewritten without the host. The host stays out at that domain, whatever a session or an invitation says of it, until `network add-host` adds it again; at another domain it comes back by its own word. On stderr stands what the command does not reach: the sessions and the hosts of this network that run now, the hosts whose setup line names the one taken out, and the invitations printed before.\nRefuses: a network with no configuration file here; a domain that no host of the network has; a domain that several hosts have, naming the id of each; the only host of a network; a list of the hosts taken out that cannot be read.";

/// How a person names the host that is gone.
#[derive(Debug, Clone)]
pub enum HostNamed {
    AtDomain(HostDomain),
    ById(WirePublicKey),
}

impl HostNamed {
    /// Whether the host is one that is named so.
    fn names(&self, host: &HostAtADomain) -> bool {
        match self {
            Self::AtDomain(domain) => host.domain == *domain,
            Self::ById(id) => host.id == *id,
        }
    }
}

impl fmt::Display for HostNamed {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AtDomain(domain) => write!(formatter, "at {}", domain.as_str()),
            Self::ById(_) => formatter.write_str("of that id"),
        }
    }
}

/// What the id of a host is, for a person who looks for it.
fn id_in_the_file() -> String {
    format!("the {HEX_CHARS_PER_KEY} hexadecimal digits that stand as `id` in the network's file")
}

/// Why a text names no host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoHostNamed {
    NoIdOfAHost,
    NeitherDomainNorId,
}

impl fmt::Display for NoHostNamed {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoIdOfAHost => {
                write!(
                    formatter,
                    "is no host's id: compare it with {}",
                    id_in_the_file()
                )
            }
            Self::NeitherDomainNorId => write!(
                formatter,
                "must be the domain of a host, such as `relay.example.com`, or a host's id, {}",
                id_in_the_file()
            ),
        }
    }
}

impl std::error::Error for NoHostNamed {}

/// Reads the domain of a host, or the id that names one of several at a domain.
pub fn parse_host_named(text: &str) -> Result<HostNamed, NoHostNamed> {
    if let Ok(id) = parse_public_key(text) {
        return Ok(HostNamed::ById(id.into()));
    }
    let is_meant_as_an_id = text.len() >= DIGITS_OF_A_CUT_ID
        && text.chars().all(|character| character.is_ascii_hexdigit());
    if is_meant_as_an_id {
        return Err(NoHostNamed::NoIdOfAHost);
    }
    HostDomain::of_text(text)
        .map(HostNamed::AtDomain)
        .ok_or(NoHostNamed::NeitherDomainNorId)
}

/// Why no host was taken out.
#[derive(Debug)]
pub enum HostNotRemoved {
    NoHostAtAll {
        network: Handle,
    },
    NoneNamedSo {
        network: Handle,
        named: HostNamed,
        domains: BTreeSet<HostDomain>,
    },
    SeveralAtTheDomain {
        network: Handle,
        domain: HostDomain,
        ids: BTreeSet<WirePublicKey>,
        answering: Result<BTreeSet<WirePublicKey>, HostsNotAsked>,
    },
    TheOnlyOne {
        network: Handle,
    },
}

impl fmt::Display for HostNotRemoved {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoHostAtAll { network } => write!(
                formatter,
                "network {} names no host here, so there is none to take out",
                network.as_str()
            ),
            Self::NoneNamedSo {
                network,
                named,
                domains,
            } => write!(
                formatter,
                "network {} names no host {named}. The domains of its hosts: {}",
                network.as_str(),
                listed(domains.iter().map(HostDomain::as_str))
            ),
            Self::SeveralAtTheDomain {
                network,
                domain,
                ids,
                answering,
            } => {
                write!(
                    formatter,
                    "network {} names {} hosts at {}, so none was taken out: {}. ",
                    network.as_str(),
                    ids.len(),
                    domain.as_str(),
                    listed_digits(ids)
                )?;
                write_who_answers(formatter, answering)?;
                write!(
                    formatter,
                    ". Take out the one that is gone by its id: {}",
                    remove_host_command(network.as_str(), "<id>")
                )
            }
            Self::TheOnlyOne { network } => write!(
                formatter,
                "without that host network {name} has none left that was added by hand or heard in the last {LEARNED_HOST_EXPIRY_DAYS} days, and its sessions would meet on this machine alone, so it was not taken out. Add another first: with `{}`, the line that a running host printed at its start, or with {}, which makes a new one",
                add_host_command(network),
                prepare_host_command(network.as_str()),
                name = network.as_str()
            ),
        }
    }
}

/// Writes which of several hosts answer now, or why nobody knows.
fn write_who_answers(
    formatter: &mut fmt::Formatter<'_>,
    answering: &Result<BTreeSet<WirePublicKey>, HostsNotAsked>,
) -> fmt::Result {
    match answering {
        Ok(none) if none.is_empty() => formatter.write_str("None of them answers there now"),
        Ok(answering) => write!(
            formatter,
            "Answering there now: {}",
            listed_digits(answering)
        ),
        Err(not_asked) => write!(
            formatter,
            "Which of them answers there now is not known: {not_asked}"
        ),
    }
}

/// The digits of the ids as a sentence lists them.
fn listed_digits(ids: &BTreeSet<WirePublicKey>) -> String {
    let digits: BTreeSet<String> = ids
        .iter()
        .map(|id| render_key_bytes(id.as_bytes()))
        .collect();
    listed(digits.iter().map(String::as_str))
}

/// The names as a sentence lists them.
fn listed<'name>(names: impl Iterator<Item = &'name str>) -> String {
    names.collect::<Vec<_>>().join(ITEM_SEPARATOR)
}

/// A host of a network's file: at its domain, by which it is named, and at its relay, where it is dialed.
struct HostInTheFile {
    at_its_domain: HostAtADomain,
    at_its_relay: EndpointAddr,
}

/// Each host of the network's file, refusing one whose id or relay is none.
fn hosts_in_the_file(
    config: &NetworkConfig,
    config_file: &Path,
) -> Result<Vec<HostInTheFile>, NetworkFileError> {
    config
        .hosts
        .iter()
        .enumerate()
        .map(|(index_in_hosts, host)| {
            let id =
                public_key_of_host(host).map_err(key_of_no_use(config_file, StoredKey::HostId))?;
            let (at_its_domain, relay) =
                HostAtADomain::of(host)
                    .zip(host_relay_url(&host.relay))
                    .ok_or_else(|| relay_of_no_use(index_in_hosts, config_file))?;
            Ok(HostInTheFile {
                at_its_domain,
                at_its_relay: EndpointAddr::from_parts(id, [TransportAddr::Relay(relay)]),
            })
        })
        .collect()
}

/// A host to be taken out of a network while no other keeper writes a network's file.
pub struct HostToRemove<'typed> {
    pub network: &'typed Handle,
    pub named: &'typed HostNamed,
    pub alone: LockedDirectory,
    pub now: UnixSeconds,
}

impl HostToRemove<'_> {
    /// Writes the host down as removed, rewrites the network's file without it, and tells the record what still names it.
    pub fn take_out(
        self,
        directories: &KeptDirectories,
        filesystem: &impl NetworkFilesystem,
        who_answers: &WhoAnswers<'_>,
        record: &mut impl Write,
    ) -> Result<(), Failure> {
        let network = || self.network.clone();
        let (config_file, config) = load_configured_network(self.network, directories, filesystem)?;
        let removed = RemovedHosts::of_network(self.network, directories, filesystem)?;
        let hosts = hosts_in_the_file(&config, &config_file)?;
        if hosts.is_empty() {
            return Err(HostNotRemoved::NoHostAtAll { network: network() }.into());
        }
        let (named, others): (Vec<_>, Vec<_>) = hosts
            .into_iter()
            .partition(|host| self.named.names(&host.at_its_domain));
        if named.is_empty() {
            return Err(HostNotRemoved::NoneNamedSo {
                network: network(),
                named: self.named.clone(),
                domains: others
                    .into_iter()
                    .map(|host| host.at_its_domain.domain)
                    .collect(),
            }
            .into());
        }
        let ids: BTreeSet<_> = named.iter().map(|host| host.at_its_domain.id).collect();
        if let HostNamed::AtDomain(domain) = self.named
            && ids.len() > 1
        {
            drop(self.alone);
            return Err(HostNotRemoved::SeveralAtTheDomain {
                network: network(),
                domain: domain.clone(),
                ids,
                answering: who_answers(named.into_iter().map(|host| host.at_its_relay).collect()),
            }
            .into());
        }
        rewrite(
            &config,
            &removed.with(named.into_iter().map(|host| host.at_its_domain)),
            &self.alone,
            filesystem,
            &config_file,
            self.now,
            COMMAND_LOCK_WAIT,
        )
        .map_err(|refusal| match refusal {
            NetworkFileError::NoHostLeft { network, .. } => {
                HostNotRemoved::TheOnlyOne { network }.into()
            }
            unwritten => Failure::Config(unwritten),
        })?;
        write_what_still_names_it(self.network.as_str(), record)
    }
}

/// Writes a line for each of what the command does not reach: whatever of the network runs now, the hosts whose setup line names it, and the invitations printed before.
fn write_what_still_names_it(network: &str, record: &mut impl Write) -> Result<(), Failure> {
    writeln!(
        record,
        "network {network}: each session and each host of it that runs now goes on asking the host that was taken out until it is started again, and a host whose setup line names it asks at every start\nnetwork {network}: an invitation printed before now still names the host that was taken out; {} prints one without it",
        show_invitation_command(network)
    )
    .map_err(Failure::Output)
}
