//! The hosts that a person took out of a network here: the one place that decides whether a host counts as removed.

use std::collections::BTreeSet;
use std::io;
use std::path::PathBuf;

use estafette::config::{Host, NetworkConfig, host_relay_url};
use estafette::handle::Handle;
use estafette::keys::{parse_public_key, render_key_bytes};
use estafette::wire::WirePublicKey;
use iroh::RelayUrl;

use crate::free_directory::LockedDirectory;
use crate::in_the_way::FileTextReader;
use crate::kept_directories::KeptDirectories;
use crate::network_commands::NetworkFilesystem;
use crate::network_file::{NetworkFileError, why_unread};

/// What stands between the id and the address on a line of the list.
const BETWEEN_ID_AND_ADDRESS: char = ' ';

/// A host at one address, which is removed there and nowhere else.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct HostAtAnAddress {
    id: WirePublicKey,
    relay: RelayUrl,
}

impl HostAtAnAddress {
    /// The host at the address it has, none where that is no host's.
    fn of(host: &Host) -> Option<Self> {
        host_relay_url(&host.relay).map(|relay| Self { id: host.id, relay })
    }

    /// The host that the line of the list names, none where it names none.
    fn on_line(line: &str) -> Option<Self> {
        let (id, relay) = line.split_once(BETWEEN_ID_AND_ADDRESS)?;
        Some(Self {
            id: parse_public_key(id).ok()?.into(),
            relay: host_relay_url(relay)?,
        })
    }

    /// The line of the list that names this host.
    fn line(&self) -> String {
        format!(
            "{}{BETWEEN_ID_AND_ADDRESS}{}\n",
            render_key_bytes(self.id.as_bytes()),
            self.relay
        )
    }
}

/// The hosts removed from one network here, as their list on the disk has them.
pub struct RemovedHosts {
    list: PathBuf,
    hosts: BTreeSet<HostAtAnAddress>,
}

impl RemovedHosts {
    /// Those of the network's list, none where no list stands.
    ///
    /// # Errors
    /// Returns a `NetworkFileError` naming the list where it cannot be read or a line of it names no host.
    pub fn of_network(
        network: &Handle,
        directories: &KeptDirectories,
        filesystem: &impl FileTextReader,
    ) -> Result<Self, NetworkFileError> {
        let list = directories.removed_hosts_file(network);
        let text = match filesystem.read_text(&list) {
            Ok(text) => text,
            Err(unread) => match why_unread(&list, unread, filesystem) {
                NetworkFileError::Read { source, .. }
                    if source.kind() == io::ErrorKind::NotFound =>
                {
                    String::new()
                }
                refusal => return Err(refusal),
            },
        };
        let hosts = text
            .lines()
            .zip(1..)
            .map(|(line, number)| {
                HostAtAnAddress::on_line(line).ok_or_else(|| {
                    NetworkFileError::NoHostOnALineOfTheRemoved {
                        path: list.clone(),
                        line: number,
                    }
                })
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { list, hosts })
    }

    /// None, for a test whose network never had a host removed.
    #[cfg(test)]
    pub const fn none() -> Self {
        Self {
            list: PathBuf::new(),
            hosts: BTreeSet::new(),
        }
    }

    /// Whether the host was removed at the address it has.
    pub fn holds(&self, host: &Host) -> bool {
        HostAtAnAddress::of(host).is_some_and(|host| self.hosts.contains(&host))
    }

    /// The network without the hosts that were removed from it.
    pub fn left_out_of(&self, network: &NetworkConfig) -> NetworkConfig {
        let mut left = network.clone();
        left.hosts.retain(|host| !self.holds(host));
        left
    }

    /// These and the hosts, once the list on the disk has them all.
    ///
    /// # Errors
    /// Returns a `NetworkFileError` naming the list where it cannot be written.
    pub fn with(
        mut self,
        hosts: &[&Host],
        alone: &LockedDirectory,
        filesystem: &impl NetworkFilesystem,
    ) -> Result<Self, NetworkFileError> {
        self.hosts
            .extend(hosts.iter().filter_map(|host| HostAtAnAddress::of(host)));
        self.written(alone, filesystem)
    }

    /// These but the host at the address it has, once the list on the disk names it no longer.
    ///
    /// # Errors
    /// Returns a `NetworkFileError` naming the list where it cannot be written.
    pub fn without(
        mut self,
        host: &Host,
        alone: &LockedDirectory,
        filesystem: &impl NetworkFilesystem,
    ) -> Result<Self, NetworkFileError> {
        let was_removed = HostAtAnAddress::of(host).is_some_and(|host| self.hosts.remove(&host));
        if was_removed {
            self.written(alone, filesystem)
        } else {
            Ok(self)
        }
    }

    /// Writes the list whole while the lock on the networks' directory is held.
    fn written(
        self,
        _alone: &LockedDirectory,
        filesystem: &impl NetworkFilesystem,
    ) -> Result<Self, NetworkFileError> {
        let text: String = self.hosts.iter().map(HostAtAnAddress::line).collect();
        match filesystem.replace_owner_only_file(&self.list, &text) {
            Ok(()) => Ok(self),
            Err(source) => Err(NetworkFileError::Write {
                path: self.list,
                source,
            }),
        }
    }
}
