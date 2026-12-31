//! The taking out of a host that is gone for good: found by what a person knows of it, written down as removed, and left out of the network's file.

use std::collections::BTreeSet;
use std::fmt;
use std::io::Write;

use estafette::cli::handed_invitation::{prepare_host_command, show_invitation_command};
use estafette::cli::infra::{RelayDomain, RelayDomainRefused, parse_relay_domain};
use estafette::cli::lines::add_host_command;
use estafette::config::{Host, host_relay_url};
use estafette::handle::Handle;
use estafette::keys::{parse_public_key, render_key_bytes};
use estafette::program::network_command;
use estafette::wire::WirePublicKey;

use crate::free_directory::LockedDirectory;
use crate::host_answers::{HostsNotAsked, WhoAnswers};
use crate::kept_directories::KeptDirectories;
use crate::network_commands::{Failure, NetworkFilesystem, load_configured_network};
use crate::network_file::{COMMAND_LOCK_WAIT, UnixSeconds, hosts_merged_into, rewrite};
use crate::removed_hosts::RemovedHosts;

/// What stands between two hosts that a sentence names.
const ITEM_SEPARATOR: &str = ", ";
/// What ends a domain that is given from the root of all names, which is the same host without it.
const ROOT_DOT: char = '.';

pub const REMOVE_HOST_ABOUT: &str = "Take a host that is gone for good out of a network";
pub const REMOVE_HOST_LONG_ABOUT: &str = "Take a host that is gone for good out of a network configured here.\n\nReads: the network configuration file and the list of the hosts taken out; where several hosts stand at the domain, it asks each whether it answers now.\nProduces: the list `<network>.removed-hosts` beside the configuration file, readable by you alone, with the host's id and address, and the configuration file rewritten without the host. The host stays out at that address, whatever a session or an invitation says of it, until `network add-host` adds it again; at another address it comes back by its own word. On stderr stands what the command does not reach: the sessions of this network that run here, and the invitations printed before.\nRefuses: a network with no configuration file here; a domain that no host of the network has; a domain that several hosts have, naming the id of each; the only host of a network; a list of the hosts taken out that cannot be read.";

/// How a person names the host that is gone.
#[derive(Debug, Clone)]
pub enum HostNamed {
    AtDomain(RelayDomain),
    ById(WirePublicKey),
}

impl HostNamed {
    /// Whether the host is one that is named so.
    fn names(&self, host: &Host) -> bool {
        match self {
            Self::AtDomain(domain) => domain_of(host) == domain.name().trim_end_matches(ROOT_DOT),
            Self::ById(id) => host.id == *id,
        }
    }
}

impl fmt::Display for HostNamed {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AtDomain(domain) => write!(formatter, "at {}", domain.name()),
            Self::ById(_) => formatter.write_str("of that id"),
        }
    }
}

/// Reads the domain of a host, or the id that names one of several at a domain.
pub fn parse_host_named(text: &str) -> Result<HostNamed, RelayDomainRefused> {
    parse_public_key(text).map_or_else(
        |_no_id| parse_relay_domain(text).map(HostNamed::AtDomain),
        |id| Ok(HostNamed::ById(id.into())),
    )
}

/// Why no host was taken out.
#[derive(Debug)]
pub enum HostNotRemoved {
    NoneNamedSo {
        network: Handle,
        named: HostNamed,
        domains: BTreeSet<String>,
    },
    SeveralNamedSo {
        network: Handle,
        named: HostNamed,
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
            Self::NoneNamedSo {
                network, domains, ..
            } if domains.is_empty() => write!(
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
                listed(domains)
            ),
            Self::SeveralNamedSo {
                network,
                named,
                ids,
                answering,
            } => {
                write!(
                    formatter,
                    "network {} names {} hosts {named}, so none was taken out: {}. ",
                    network.as_str(),
                    ids.len(),
                    listed(&digits_of(ids))
                )?;
                write_who_answers(formatter, answering)?;
                write!(
                    formatter,
                    ". Take out the one that is gone by its id: {}",
                    network_command(&format!("remove-host {} '<id>'", network.as_str()))
                )
            }
            Self::TheOnlyOne { network } => write!(
                formatter,
                "that is the only host of network {name}, and without one its sessions meet on this machine alone, so it was not taken out. Add another first: with `{}`, the line that a running host printed at its start, or with {}, which makes a new one",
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
            listed(&digits_of(answering))
        ),
        Err(not_asked) => write!(
            formatter,
            "Which of them answers there now is not known: {not_asked}"
        ),
    }
}

/// The digits of each id.
fn digits_of(ids: &BTreeSet<WirePublicKey>) -> BTreeSet<String> {
    ids.iter()
        .map(|id| render_key_bytes(id.as_bytes()))
        .collect()
}

/// The names as a sentence lists them.
fn listed(names: &BTreeSet<String>) -> String {
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    names.join(ITEM_SEPARATOR)
}

/// The domain at which the host stands, or its relay as it is written where that has none.
fn domain_of(host: &Host) -> String {
    host_relay_url(&host.relay)
        .and_then(|relay| Some(relay.host_str()?.trim_end_matches(ROOT_DOT).to_owned()))
        .unwrap_or_else(|| host.relay.clone())
}

/// A host to be taken out of a network while no other keeper writes a network's file.
pub struct HostToRemove<'typed> {
    pub network: &'typed Handle,
    pub named: &'typed HostNamed,
    pub alone: LockedDirectory,
    pub now: UnixSeconds,
    /// Whether a session that runs here holds the key of a member of the network.
    pub a_session_runs: bool,
}

impl HostToRemove<'_> {
    /// Writes the host down as removed, rewrites the network's file without it, and tells the record what still names it.
    pub fn removed(
        self,
        directories: &KeptDirectories,
        filesystem: &impl NetworkFilesystem,
        who_answers: &WhoAnswers<'_>,
        record: &mut impl Write,
    ) -> Result<(), Failure> {
        let (config_file, config) = load_configured_network(self.network, directories, filesystem)?;
        let removed = RemovedHosts::of_network(self.network, directories, filesystem)?;
        let named: Vec<&Host> = config
            .hosts
            .iter()
            .filter(|host| self.named.names(host))
            .collect();
        let ids: BTreeSet<WirePublicKey> = named.iter().map(|host| host.id).collect();
        if ids.is_empty() {
            return Err(HostNotRemoved::NoneNamedSo {
                network: self.network.clone(),
                named: self.named.clone(),
                domains: config.hosts.iter().map(domain_of).collect(),
            }
            .into());
        }
        if ids.len() > 1 {
            drop(self.alone);
            return Err(HostNotRemoved::SeveralNamedSo {
                network: self.network.clone(),
                named: self.named.clone(),
                answering: who_answers(&named),
                ids,
            }
            .into());
        }
        let is_the_only_one = hosts_merged_into(&config, &config, &removed, self.now)
            .iter()
            .all(|host| ids.contains(&host.id));
        if is_the_only_one {
            return Err(HostNotRemoved::TheOnlyOne {
                network: self.network.clone(),
            }
            .into());
        }
        let removed = removed.with(&named, &self.alone, filesystem)?;
        rewrite(
            &config,
            &removed,
            &self.alone,
            filesystem,
            &config_file,
            self.now,
            COMMAND_LOCK_WAIT,
        )?;
        self.write_what_still_names_it(record)
    }

    /// Writes a line for each of what the command does not reach: the sessions that run here, where any does, and the invitations printed before.
    fn write_what_still_names_it(&self, record: &mut impl Write) -> Result<(), Failure> {
        let network = self.network.as_str();
        if self.a_session_runs {
            writeln!(
                record,
                "network {network}: the sessions that run here now go on asking the host that was taken out until they are started again"
            )
            .map_err(Failure::Output)?;
        }
        writeln!(
            record,
            "network {network}: an invitation printed before now still names the host that was taken out; {} prints one without it",
            show_invitation_command(network)
        )
        .map_err(Failure::Output)
    }
}
