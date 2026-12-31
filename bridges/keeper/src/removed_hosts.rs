//! The hosts that a person took out of a network here: the one place that decides whether a host counts as removed.

use std::collections::BTreeSet;
use std::io;
use std::path::PathBuf;

use estafette::config::{Host, NetworkConfig, host_relay_url};
use estafette::handle::Handle;
use estafette::keys::{parse_public_key, render_key_bytes};
use estafette::wire::WirePublicKey;
use iroh::RelayUrl;

use crate::in_the_way::FileTextReader;
use crate::kept_directories::KeptDirectories;
use crate::network_commands::NetworkFilesystem;
use crate::network_file::{NetworkFileError, why_unread};

/// What stands between the id and the domain on a line of the list.
const BETWEEN_ID_AND_DOMAIN: char = ' ';
/// What ends a domain that is given from the root of all names, which is the same domain without it.
const ROOT_DOT: char = '.';
/// What stands before the domain in the address of every host.
const BEFORE_A_DOMAIN: &str = "https://";

/// The domain of a host in the one form in which domains are compared: in lowercase, with no dot at its end, no port and no slash.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct HostDomain(String);

impl HostDomain {
    /// The domain that the text is, none where it is anything else or more.
    pub fn of_text(text: &str) -> Option<Self> {
        let name = text.to_ascii_lowercase();
        let relay: RelayUrl = format!("{BEFORE_A_DOMAIN}{name}").parse().ok()?;
        if relay.host_str() == Some(name.as_str()) {
            Self::of_relay(&relay)
        } else {
            None
        }
    }

    /// The domain at which the relay stands, none where its address has none.
    fn of_relay(relay: &RelayUrl) -> Option<Self> {
        let name = relay.host_str()?.trim_end_matches(ROOT_DOT);
        (!name.is_empty()).then(|| Self(name.to_owned()))
    }

    /// The domain as it is written.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A host at one domain, which is removed there and nowhere else.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct HostAtADomain {
    pub id: WirePublicKey,
    pub domain: HostDomain,
}

impl HostAtADomain {
    /// The host at the domain of its address, none where that is no host's.
    pub fn of(host: &Host) -> Option<Self> {
        let domain = HostDomain::of_relay(&host_relay_url(&host.relay)?)?;
        Some(Self {
            id: host.id,
            domain,
        })
    }

    /// The host that the line of the list names, none where it names none.
    fn on_line(line: &str) -> Option<Self> {
        let (id, domain) = line.split_once(BETWEEN_ID_AND_DOMAIN)?;
        Some(Self {
            id: parse_public_key(id).ok()?.into(),
            domain: HostDomain::of_text(domain)?,
        })
    }

    /// The line of the list that names this host.
    fn line(&self) -> String {
        format!(
            "{}{BETWEEN_ID_AND_DOMAIN}{}\n",
            render_key_bytes(self.id.as_bytes()),
            self.domain.as_str()
        )
    }
}

/// The hosts removed from one network here, as their list on the disk has them or as a person's word is about to change it.
pub struct RemovedHosts {
    network: Handle,
    list: PathBuf,
    /// The text of the list as it was read, none where no list stood.
    text_before: Option<String>,
    hosts: BTreeSet<HostAtADomain>,
    is_changed: bool,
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
        let text_before = match filesystem.read_text(&list) {
            Ok(text) => Some(text),
            Err(unread) => match why_unread(&list, unread, filesystem) {
                NetworkFileError::Read { source, .. }
                    if source.kind() == io::ErrorKind::NotFound =>
                {
                    None
                }
                refusal => return Err(refusal),
            },
        };
        let hosts = text_before
            .as_deref()
            .unwrap_or_default()
            .lines()
            .zip(1..)
            .map(|(line, number)| {
                HostAtADomain::on_line(line).ok_or_else(|| {
                    NetworkFileError::NoHostOnALineOfTheRemoved {
                        path: list.clone(),
                        line: number,
                    }
                })
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            network: network.clone(),
            list,
            text_before,
            hosts,
            is_changed: false,
        })
    }

    /// None, for a test whose network never had a host removed.
    #[cfg(test)]
    pub fn none() -> Self {
        Self {
            network: Handle::local_network(),
            list: PathBuf::new(),
            text_before: None,
            hosts: BTreeSet::new(),
            is_changed: false,
        }
    }

    /// Whether the host was removed at the domain it has.
    pub fn holds(&self, host: &Host) -> bool {
        HostAtADomain::of(host).is_some_and(|host| self.hosts.contains(&host))
    }

    /// The network without the hosts that were removed from it.
    pub fn left_out_of(&self, network: &NetworkConfig) -> NetworkConfig {
        let mut left = network.clone();
        left.hosts.retain(|host| !self.holds(host));
        left
    }

    /// Refuses the network that is left no host where one of those it had is a removed one, the one rule for whatever merges hosts into its file or joins.
    ///
    /// # Errors
    /// Returns `NoHostLeft` for such a network.
    pub fn require_a_host_left<'host>(
        &self,
        left: &[Host],
        had: impl IntoIterator<Item = &'host Host>,
    ) -> Result<(), NetworkFileError> {
        if left.is_empty() && had.into_iter().any(|host| self.holds(host)) {
            Err(NetworkFileError::NoHostLeft {
                network: self.network.clone(),
                list: self.list.clone(),
            })
        } else {
            Ok(())
        }
    }

    /// These and the hosts, for the list to name from the next write of the network's file on.
    pub fn with(mut self, hosts: impl IntoIterator<Item = HostAtADomain>) -> Self {
        for host in hosts {
            self.is_changed |= self.hosts.insert(host);
        }
        self
    }

    /// These but the host at the domain it has, for the list to name it no longer from the next write of the network's file on.
    pub fn without(mut self, host: &Host) -> Self {
        self.is_changed |= HostAtADomain::of(host).is_some_and(|host| self.hosts.remove(&host));
        self
    }

    /// Writes the list where a person's word changed it, then has the network's file written, whose lock is held, and puts the list back as it stood where that was not.
    ///
    /// # Errors
    /// Returns a `NetworkFileError` where the list cannot be written or put back, and the one of the network's file.
    pub fn written_before(
        &self,
        filesystem: &impl NetworkFilesystem,
        write_network_file: impl FnOnce() -> Result<bool, NetworkFileError>,
    ) -> Result<bool, NetworkFileError> {
        if !self.is_changed {
            return write_network_file();
        }
        let text: String = self.hosts.iter().map(HostAtADomain::line).collect();
        filesystem
            .replace_owner_only_file(&self.list, &text)
            .map_err(|source| NetworkFileError::Write {
                path: self.list.clone(),
                source,
            })?;
        let is_written = write_network_file();
        if matches!(is_written, Ok(true)) {
            return is_written;
        }
        match self.put_back(filesystem) {
            Ok(()) => is_written,
            Err(source) => Err(NetworkFileError::ListNotPutBack {
                unwritten: is_written.err().map(Box::new),
                list: self.list.clone(),
                source,
            }),
        }
    }

    /// Has the list stand as it was read, or not at all where none stood.
    fn put_back(&self, filesystem: &impl NetworkFilesystem) -> io::Result<()> {
        self.text_before.as_ref().map_or_else(
            || match filesystem.remove_file(&self.list) {
                Err(gone) if gone.kind() == io::ErrorKind::NotFound => Ok(()),
                ended => ended,
            },
            |text| filesystem.replace_owner_only_file(&self.list, text),
        )
    }
}
