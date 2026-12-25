use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use data_encoding::HEXLOWER;
use estafette_private_entry::write_atomically;
use iroh::RelayUrl;
use serde::{Deserialize, Serialize};

use crate::clock::MILLIS_PER_SECOND;
use crate::crypto::KEY_LEN;
use crate::keys::{HEX_CHARS_PER_KEY, render_key_bytes};
use crate::wire::{self, MAX_RELAY_URL_BYTES};

const HIDDEN_SECRET_DEBUG_TEXT: &str = "..";
pub(crate) const SECRET_FIELD: &str = "secret";
pub(crate) const OWNER_FIELD: &str = "owner";
const MILLIS_PER_DAY: u64 = 24 * 60 * 60 * MILLIS_PER_SECOND;
const LEARNED_HOST_EXPIRY_DAYS: u64 = 30;
const LEARNED_HOST_EXPIRY_MILLIS: u64 = LEARNED_HOST_EXPIRY_DAYS * MILLIS_PER_DAY;
const RELAY_URL_SCHEME: &str = "https";
const HOST_RELAY_FIELD: &str = "host relay";
pub(crate) const HOST_ID_FIELD: &str = "host id";
/// The field of a network's file that lists its hosts.
const HOSTS_FIELD: &str = "hosts";
const SERDE_MISSING_FIELD_PREFIX: &str = "missing field `";
const SERDE_UNKNOWN_FIELD_PREFIX: &str = "unknown field `";
const SERDE_WRONG_VALUE_PREFIXES: [&str; 3] =
    ["invalid type: ", "invalid value: ", "invalid length "];
const SERDE_EXPECTED_SEPARATOR: &str = ", expected ";
const SERDE_NAME_QUOTE: char = '`';
const NEWLINE: u8 = b'\n';

/// A timestamp of spec 3.1: milliseconds since the Unix epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UnixMillis(pub u64);

impl UnixMillis {
    /// The timestamp at the start of a whole second since the Unix epoch.
    const fn at_unix_second(unix_seconds: u64) -> Self {
        Self(unix_seconds.saturating_mul(MILLIS_PER_SECOND))
    }

    /// Whether more than the span has passed from this timestamp to `now`.
    const fn is_older_than(self, span_millis: u64, now: Self) -> bool {
        now.0.saturating_sub(self.0) > span_millis
    }
}

/// Where a host came from: the owner configured it and nothing removes it, or this member learned it and it expires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostOrigin {
    Configured,
    Learned { heard: UnixMillis },
}

/// Whether adding a host replaced the relay of a host the configuration already named.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RelayChange {
    Replaced,
    NotReplaced,
}

/// The relays of one host that two configurations name differently: the one it stays at and the other's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostAtTwoRelays {
    pub stays: String,
    pub other: String,
}

/// One host of a network: its node id, relay, newest accepted record `ts`, and its origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Host {
    pub id: wire::WirePublicKey,
    pub relay: String,
    pub ts: Option<u64>,
    pub origin: HostOrigin,
}

/// A known host as the configuration file spells it.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireHost {
    id: String,
    relay: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ts: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    heard: Option<UnixMillis>,
}

impl WireHost {
    /// The host this entry of `hosts` names, refused when its id is no lowercase hex key or its relay is no host relay.
    fn into_host(self, index_in_hosts: usize, path: &Path) -> Result<Host, ConfigError> {
        let Some(id) = lowercase_hex_key_bytes(&self.id).map(wire::WirePublicKey::from_bytes)
        else {
            return Err(host_refusal(
                path,
                index_in_hosts,
                HOST_ID_FIELD,
                AcceptedValue::HexKey,
            ));
        };
        let host = Host {
            id,
            relay: self.relay,
            ts: self.ts,
            origin: self
                .heard
                .map_or(HostOrigin::Configured, |heard| HostOrigin::Learned {
                    heard,
                }),
        };
        host.validate_relay(index_in_hosts, path)?;
        Ok(host)
    }
}

impl From<&Host> for WireHost {
    fn from(host: &Host) -> Self {
        Self {
            id: render_key_bytes(host.id.as_bytes()),
            relay: host.relay.clone(),
            ts: host.ts,
            heard: match host.origin {
                HostOrigin::Configured => None,
                HostOrigin::Learned { heard } => Some(heard),
            },
        }
    }
}

/// A network configuration as the configuration file spells it.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireNetworkConfig {
    secret: String,
    owner: String,
    hosts: Vec<WireHost>,
}

impl From<&NetworkConfig> for WireNetworkConfig {
    fn from(config: &NetworkConfig) -> Self {
        Self {
            secret: config.secret.clone(),
            owner: config.owner.clone(),
            hosts: config.hosts.iter().map(WireHost::from).collect(),
        }
    }
}

/// The durable state of one network: its secret, its owner key, and its hosts.
#[derive(Clone, PartialEq, Eq)]
pub struct NetworkConfig {
    pub secret: String,
    pub owner: String,
    pub hosts: Vec<Host>,
}

impl fmt::Debug for NetworkConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("NetworkConfig")
            .field("secret", &format_args!("{HIDDEN_SECRET_DEBUG_TEXT}"))
            .field("owner", &self.owner)
            .field("hosts", &self.hosts)
            .finish()
    }
}

/// The set of values a configuration field accepts, rendered from the limits that enforce it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcceptedValue {
    HexKey,
    RelayUrl,
}

impl fmt::Display for AcceptedValue {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HexKey => write!(
                formatter,
                "{HEX_CHARS_PER_KEY} lowercase hexadecimal characters"
            ),
            Self::RelayUrl => write!(
                formatter,
                "an {RELAY_URL_SCHEME} URL of at most {MAX_RELAY_URL_BYTES} bytes"
            ),
        }
    }
}

/// Where in a configuration file a refusal points: a line and a column, both counted from one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FilePosition {
    pub line: usize,
    pub column: usize,
}

/// What a file that is no network configuration gets wrong, in words of the configuration's own shape and never of the file's content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MalformedProblem {
    MissingField { field: String },
    UnknownKey { accepted: String },
    WrongValue { expected: String },
    NotToml,
}

impl fmt::Display for MalformedProblem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingField { field } if field == HOSTS_FIELD => write!(
                formatter,
                "the field `{field}` is missing: for a network without a host, add the line `{field} = []`"
            ),
            Self::MissingField { field } => write!(formatter, "the field `{field}` is missing"),
            Self::UnknownKey { accepted } => {
                write!(formatter, "a key it does not know; it accepts {accepted}")
            }
            Self::WrongValue { expected } => {
                write!(
                    formatter,
                    "a value of the wrong type or range; expected {expected}"
                )
            }
            Self::NotToml => formatter.write_str("the text is not valid TOML"),
        }
    }
}

impl MalformedProblem {
    /// The problem a TOML decoding message names, keeping only the words the configuration's shape supplied.
    fn of_decoding_message(message: &str) -> Self {
        let shape_words = || {
            message
                .rsplit_once(SERDE_EXPECTED_SEPARATOR)
                .map(|(_, expected)| expected.to_owned())
        };
        if let Some(field) = message
            .strip_prefix(SERDE_MISSING_FIELD_PREFIX)
            .and_then(|rest| rest.split_once(SERDE_NAME_QUOTE))
            .map(|(field, _)| field.to_owned())
        {
            return Self::MissingField { field };
        }
        if message.starts_with(SERDE_UNKNOWN_FIELD_PREFIX)
            && let Some(accepted) = shape_words()
        {
            return Self::UnknownKey { accepted };
        }
        if SERDE_WRONG_VALUE_PREFIXES
            .iter()
            .any(|prefix| message.starts_with(prefix))
            && let Some(expected) = shape_words()
        {
            return Self::WrongValue { expected };
        }
        Self::NotToml
    }
}

/// The command that joins a network, as it is typed.
pub(crate) const JOIN_NETWORK_COMMAND: &str = "`estafette network join '<invitation>'`";

/// The command that makes the network, as it is typed.
pub(crate) fn create_network_command(network: &str) -> String {
    format!("`estafette network create {network}`")
}

/// Writes that no network of the name is here, and every way to get one.
pub(crate) fn write_no_network_here(
    formatter: &mut fmt::Formatter<'_>,
    network: &str,
) -> fmt::Result {
    write!(
        formatter,
        "there is no network {network} here: {} makes it, {JOIN_NETWORK_COMMAND} joins one",
        create_network_command(network)
    )
}

/// A refusal to load or rewrite a network configuration file.
#[derive(Debug)]
pub enum ConfigError {
    Read {
        path: PathBuf,
        source: io::Error,
    },
    Write {
        path: PathBuf,
        source: io::Error,
    },
    Malformed {
        path: PathBuf,
        position: Option<FilePosition>,
        problem: MalformedProblem,
    },
    Unserializable(toml::ser::Error),
    InvalidField {
        path: PathBuf,
        field: &'static str,
        accepted: AcceptedValue,
    },
    InvalidHost {
        path: PathBuf,
        entry: usize,
        field: &'static str,
        accepted: AcceptedValue,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidField {
                path,
                field,
                accepted,
            } => write!(formatter, "{}: {field} must be {accepted}", path.display()),
            Self::InvalidHost {
                path,
                entry,
                field,
                accepted,
            } => write!(
                formatter,
                "{}: the {field} of entry {entry} in hosts must be {accepted}",
                path.display()
            ),
            Self::Read { path, source } if source.kind() == io::ErrorKind::NotFound => {
                write_no_network_here(
                    formatter,
                    &path.file_stem().unwrap_or_default().to_string_lossy(),
                )
            }
            Self::Read { path, source } | Self::Write { path, source } => {
                write!(formatter, "{}: {source}", path.display())
            }
            Self::Malformed {
                path,
                position: Some(FilePosition { line, column }),
                problem,
            } => write!(
                formatter,
                "{}: not a valid network configuration at line {line}, column {column}: {problem}",
                path.display()
            ),
            Self::Malformed {
                path,
                position: None,
                problem,
            } => write!(
                formatter,
                "{}: not a valid network configuration: {problem}",
                path.display()
            ),
            Self::Unserializable(source) => {
                write!(
                    formatter,
                    "network configuration cannot be written: {source}"
                )
            }
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read { source, .. } | Self::Write { source, .. } => Some(source),
            Self::Malformed { .. }
            | Self::Unserializable(_)
            | Self::InvalidField { .. }
            | Self::InvalidHost { .. } => None,
        }
    }
}

impl Host {
    /// The host at the relay as an operator configures it: no record of it accepted yet, and never expiring.
    pub(crate) fn configured(id: wire::WirePublicKey, relay: &wire::WireRelayUrl) -> Self {
        Self {
            id,
            relay: relay.as_str().to_owned(),
            ts: None,
            origin: HostOrigin::Configured,
        }
    }

    /// Reads the relay of the host at that index of `hosts` as the wire's relay URL, naming the file and the host's entry when it is refused.
    ///
    /// # Errors
    ///
    /// Returns `ConfigError::InvalidHost` when the relay is over the wire's limit.
    pub fn wire_relay(
        &self,
        index_in_hosts: usize,
        path: &Path,
    ) -> Result<wire::WireRelayUrl, ConfigError> {
        wire::WireRelayUrl::try_from(self.relay.clone()).map_err(|_over_limit| {
            host_refusal(
                path,
                index_in_hosts,
                HOST_RELAY_FIELD,
                AcceptedValue::RelayUrl,
            )
        })
    }

    /// Refuses the host at that index of `hosts` unless its relay is a host relay.
    fn validate_relay(&self, index_in_hosts: usize, path: &Path) -> Result<(), ConfigError> {
        if host_relay_url(&self.relay).is_none() {
            return Err(host_refusal(
                path,
                index_in_hosts,
                HOST_RELAY_FIELD,
                AcceptedValue::RelayUrl,
            ));
        }
        Ok(())
    }

    /// Combines two records of one host: the relay of the record with the larger `ts` (the newer's on a tie), the larger `ts`, the later `heard`, configured if either is.
    fn merged_with(&self, newer: &Self) -> Self {
        let origin = match (self.origin, newer.origin) {
            (HostOrigin::Learned { heard: earlier }, HostOrigin::Learned { heard: later }) => {
                HostOrigin::Learned {
                    heard: earlier.max(later),
                }
            }
            (HostOrigin::Configured | HostOrigin::Learned { .. }, HostOrigin::Configured)
            | (HostOrigin::Configured, HostOrigin::Learned { .. }) => HostOrigin::Configured,
        };
        let relay_of_larger_ts = if newer.ts >= self.ts {
            &newer.relay
        } else {
            &self.relay
        };
        Self {
            id: newer.id,
            relay: relay_of_larger_ts.clone(),
            ts: self.ts.max(newer.ts),
            origin,
        }
    }

    /// Says whether the host was learned from a peer and was last heard longer ago than the learned-host expiry.
    const fn is_expired_learned_host(&self, now: UnixMillis) -> bool {
        match self.origin {
            HostOrigin::Configured => false,
            HostOrigin::Learned { heard } => heard.is_older_than(LEARNED_HOST_EXPIRY_MILLIS, now),
        }
    }
}

impl NetworkConfig {
    /// Reads and validates the configuration file at `path`.
    ///
    /// # Errors
    /// Returns a `ConfigError` when the file cannot be read or is not a valid network configuration.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        Self::from_read(path, fs::read_to_string(path))
    }

    /// Validates the text a read of the file at `path` returned, naming the file when the read failed or the text is no network configuration.
    ///
    /// # Errors
    /// Returns a `ConfigError` when the read failed or the text is not a valid network configuration.
    pub(crate) fn from_read(path: &Path, read: io::Result<String>) -> Result<Self, ConfigError> {
        parse(path, &read.map_err(read_error(path))?)
    }

    /// Merges this configuration with the file's current content, drops expired learned hosts, writes the result whole, and returns it.
    ///
    /// # Errors
    /// Returns a `ConfigError` when this configuration or the file is malformed, or the file cannot be read or written.
    pub fn rewrite(&self, path: &Path, now_unix_seconds: u64) -> Result<Self, ConfigError> {
        self.rewritten_through(
            path,
            fs::read_to_string(path),
            write_atomically,
            now_unix_seconds,
        )
    }

    /// Merges this configuration with the text a read of the file at `path` returned, a missing file counting as no content, drops expired learned hosts, hands the result's text to `write`, and returns the result.
    ///
    /// # Errors
    /// Returns a `ConfigError` when this configuration or the text is malformed, the read failed otherwise than by a missing file, or the write failed.
    pub(crate) fn rewritten_through(
        &self,
        path: &Path,
        current: io::Result<String>,
        write: impl FnOnce(&Path, &str) -> io::Result<()>,
        now_unix_seconds: u64,
    ) -> Result<Self, ConfigError> {
        self.validate(path)?;
        let merged = self
            .merged_with(current_configuration(path, current)?)
            .without_expired_hosts(UnixMillis::at_unix_second(now_unix_seconds));
        write(path, &merged.rendered()?).map_err(write_error(path))?;
        Ok(merged)
    }

    /// Refuses this configuration unless every field is valid, and renders it as the text of the file at `path` with one host entry for each id, sorted by id.
    ///
    /// # Errors
    /// Returns a `ConfigError` when a field is invalid or the configuration cannot be serialized.
    pub fn validated_text(&self, path: &Path) -> Result<String, ConfigError> {
        self.validate(path)?;
        self.merged_with(None).rendered()
    }

    /// Renders the configuration as the text of its file.
    fn rendered(&self) -> Result<String, ConfigError> {
        toml::to_string(&WireNetworkConfig::from(self)).map_err(ConfigError::Unserializable)
    }

    /// Refuses a configuration whose secret, owner or host relays are malformed, naming the path.
    pub(crate) fn validate(&self, path: &Path) -> Result<(), ConfigError> {
        require_secret_and_owner(path, &self.secret, &self.owner)?;
        for (index_in_hosts, host) in self.hosts.iter().enumerate() {
            host.validate_relay(index_in_hosts, path)?;
        }
        Ok(())
    }

    /// Adds the host, stamping it later than every record held of its id when it replaces that host's relay, so that no older copy wins a merge.
    pub(crate) fn add_host(&mut self, mut added: Host, now_unix_seconds: u64) -> RelayChange {
        let named: Vec<&Host> = self
            .hosts
            .iter()
            .filter(|held| held.id == added.id)
            .collect();
        let relay = host_relay_url(&added.relay);
        let change = if named
            .iter()
            .any(|held| host_relay_url(&held.relay) != relay)
        {
            added.ts = named
                .iter()
                .filter_map(|held| held.ts)
                .map(|held| held.saturating_add(1))
                .chain([now_unix_seconds])
                .max();
            RelayChange::Replaced
        } else {
            RelayChange::NotReplaced
        };
        self.hosts.push(added);
        change
    }

    /// This configuration naming the host as configured and at its relay, with every other host as it stands.
    pub(crate) fn naming(&self, host: Host, now_unix_seconds: u64) -> Self {
        let mut named = self.clone();
        named.add_host(host, now_unix_seconds);
        named.merged_with(None)
    }

    /// This configuration grown by the other's hosts that it lacks, none where it lacks none, and each host it has that the other names at another relay, which stays as it is here.
    pub(crate) fn with_hosts_added_from(
        &self,
        other: &Self,
    ) -> (Option<Self>, Vec<HostAtTwoRelays>) {
        let mut grown = self.merged_with(None);
        let mut at_two_relays = Vec::new();
        let mut lacked = Vec::new();
        for host in &other.hosts {
            match grown.hosts.iter().find(|held| held.id == host.id) {
                None => lacked.push(host.clone()),
                Some(held) if host_relay_url(&held.relay) != host_relay_url(&host.relay) => {
                    at_two_relays.push(HostAtTwoRelays {
                        stays: held.relay.clone(),
                        other: host.relay.clone(),
                    });
                }
                Some(_at_the_same_relay) => {}
            }
        }
        if lacked.is_empty() {
            return (None, at_two_relays);
        }
        grown.hosts.append(&mut lacked);
        (Some(grown.merged_with(None)), at_two_relays)
    }

    /// Merges the hosts of the configuration on disk with these hosts, combining each host's two records as `Host::merged_with` does and keeping these hosts' secret and owner.
    fn merged_with(&self, on_disk: Option<Self>) -> Self {
        let mut hosts: BTreeMap<wire::WirePublicKey, Host> = BTreeMap::new();
        let on_disk_hosts = on_disk.into_iter().flat_map(|config| config.hosts);
        for host in on_disk_hosts.chain(self.hosts.iter().cloned()) {
            let merged = match hosts.get(&host.id) {
                Some(existing) => existing.merged_with(&host),
                None => host,
            };
            hosts.insert(merged.id, merged);
        }
        Self {
            secret: self.secret.clone(),
            owner: self.owner.clone(),
            hosts: hosts.into_values().collect(),
        }
    }

    /// Drops the learned hosts whose expiry has passed.
    fn without_expired_hosts(mut self, now: UnixMillis) -> Self {
        self.hosts.retain(|host| !host.is_expired_learned_host(now));
        self
    }
}

/// Wraps a read failure of the file at the path.
fn read_error(path: &Path) -> impl FnOnce(io::Error) -> ConfigError {
    |source| ConfigError::Read {
        path: path.to_owned(),
        source,
    }
}

/// Wraps a write failure of the file at the path.
fn write_error(path: &Path) -> impl FnOnce(io::Error) -> ConfigError {
    |source| ConfigError::Write {
        path: path.to_owned(),
        source,
    }
}

/// Parses and validates the text of a configuration file read from the path.
fn parse(path: &Path, text: &str) -> Result<NetworkConfig, ConfigError> {
    let wire_config: WireNetworkConfig =
        toml::from_str(text).map_err(|decoding| ConfigError::Malformed {
            path: path.to_owned(),
            position: decoding
                .span()
                .and_then(|span| position_in(text, span.start)),
            problem: MalformedProblem::of_decoding_message(decoding.message()),
        })?;
    require_secret_and_owner(path, &wire_config.secret, &wire_config.owner)?;
    let hosts = wire_config
        .hosts
        .into_iter()
        .enumerate()
        .map(|(index_in_hosts, host)| host.into_host(index_in_hosts, path))
        .collect::<Result<_, _>>()?;
    Ok(NetworkConfig {
        secret: wire_config.secret,
        owner: wire_config.owner,
        hosts,
    })
}

/// The line and column of a byte offset in the text, both counted from one.
fn position_in(text: &str, offset: usize) -> Option<FilePosition> {
    let before = text.as_bytes().get(..offset)?;
    let lines_begun = before.split(|byte| *byte == NEWLINE).count();
    let bytes_into_line = before
        .rsplit(|byte| *byte == NEWLINE)
        .next()
        .map_or(0, <[u8]>::len);
    Some(FilePosition {
        line: lines_begun,
        column: bytes_into_line.saturating_add(1),
    })
}

/// The refusal of a host's field, naming the file and the host's entry in `hosts` counted from one, never anything the file holds.
fn host_refusal(
    path: &Path,
    index_in_hosts: usize,
    field: &'static str,
    accepted: AcceptedValue,
) -> ConfigError {
    ConfigError::InvalidHost {
        path: path.to_owned(),
        entry: index_in_hosts.saturating_add(1),
        field,
        accepted,
    }
}

/// Decodes a key from exactly its lowercase hexadecimal characters, none when the text is anything else.
fn lowercase_hex_key_bytes(value: &str) -> Option<[u8; KEY_LEN]> {
    let mut bytes = [0; KEY_LEN];
    (value.len() == HEX_CHARS_PER_KEY && HEXLOWER.decode_mut(value.as_bytes(), &mut bytes).is_ok())
        .then_some(bytes)
}

/// Refuses a secret and then an owner that is no lowercase hex key, before any host is judged.
fn require_secret_and_owner(path: &Path, secret: &str, owner: &str) -> Result<(), ConfigError> {
    require_hex_key(path, SECRET_FIELD, secret)?;
    require_hex_key(path, OWNER_FIELD, owner)
}

/// Refuses a field that is not a key in lowercase hexadecimal, naming the field.
fn require_hex_key(path: &Path, field: &'static str, value: &str) -> Result<(), ConfigError> {
    if lowercase_hex_key_bytes(value).is_some() {
        Ok(())
    } else {
        Err(ConfigError::InvalidField {
            path: path.to_owned(),
            field,
            accepted: AcceptedValue::HexKey,
        })
    }
}

/// The relay URL a host relay names, when it is an https URL within the wire's limit: the one rule for a host relay, in a record and in the configuration.
#[must_use]
pub fn host_relay_url(relay: &str) -> Option<RelayUrl> {
    if relay.len() > MAX_RELAY_URL_BYTES {
        return None;
    }
    relay
        .parse::<RelayUrl>()
        .ok()
        .filter(|url| url.scheme() == RELAY_URL_SCHEME)
}

/// Reads the configuration on disk, none when the file is absent.
fn current_configuration(
    path: &Path,
    read: io::Result<String>,
) -> Result<Option<NetworkConfig>, ConfigError> {
    match read {
        Ok(text) => parse(path, &text).map(Some),
        Err(source) if source.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(read_error(path)(source)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::KEY_LEN;
    use crate::dirs::scratch::{self, ScratchDirectory};
    use crate::keys::render_public_key;
    use crate::secret_leak_forms::{SECRET_DEBUG_CASES, text_forms_of};
    use estafette_private_entry::{OWNER_ONLY_FILE_MODE, PERMISSION_BITS_MASK};
    use iroh::SecretKey;
    use std::collections::BTreeSet;
    use std::fs;
    use std::fs::Permissions;
    use std::num::NonZeroU64;
    use std::os::unix::fs::PermissionsExt;

    const NOW_SECONDS: u64 = 1_800_000_000;
    const SECOND_INDEX_IN_HOSTS: usize = 1;
    const VALID_RELAY: &str = "https://relay.example/";
    const NOW_MILLIS: UnixMillis = UnixMillis(NOW_SECONDS * MILLIS_PER_SECOND);
    const GROUP_READABLE_FILE_MODE: u32 = 0o644;
    const CONCURRENT_WRITERS: usize = 8;
    const CONCURRENT_ROUNDS: usize = 50;

    fn scratch_directory(test_name: &str) -> ScratchDirectory {
        scratch::scratch_directory("config", test_name)
    }

    fn hex_key(digit: char) -> String {
        digit.to_string().repeat(HEX_CHARS_PER_KEY)
    }

    fn host_id(seed: u8) -> String {
        render_public_key(&SecretKey::from_bytes(&[seed; KEY_LEN]).public())
    }

    fn host_key(seed: u8) -> wire::WirePublicKey {
        wire::WirePublicKey::from(SecretKey::from_bytes(&[seed; KEY_LEN]).public())
    }

    fn heard_before(millis: u64) -> UnixMillis {
        UnixMillis(NOW_MILLIS.0.checked_sub(millis).unwrap())
    }

    fn learned(id: wire::WirePublicKey, relay: &str, ts: Option<u64>, heard: UnixMillis) -> Host {
        Host {
            id,
            relay: relay.to_owned(),
            ts,
            origin: HostOrigin::Learned { heard },
        }
    }

    /// Spec 3.4 and 3.6: a relay is a wire relay URL only up to the limit, and over it names the host's entry and its relay field.
    #[test]
    fn wire_relay_accepts_the_limit_and_refuses_one_byte_over_naming_the_entry() {
        let path = Path::new("net.toml");
        let relay_of_bytes = |bytes: usize| {
            let scheme_and_slash = "https:///".len();
            format!("https://{}/", "r".repeat(bytes - scheme_and_slash))
        };
        for bytes in (MAX_RELAY_URL_BYTES - 2)..=(MAX_RELAY_URL_BYTES + 2) {
            let host = Host {
                id: host_key(b'a'),
                relay: relay_of_bytes(bytes),
                ts: None,
                origin: HostOrigin::Configured,
            };

            let outcome = host.wire_relay(SECOND_INDEX_IN_HOSTS, path);

            if bytes <= MAX_RELAY_URL_BYTES {
                assert_eq!(outcome.unwrap().as_str(), host.relay, "{bytes} bytes");
            } else {
                match outcome.unwrap_err() {
                    ConfigError::InvalidHost {
                        path: refused_path,
                        entry,
                        field,
                        accepted,
                    } => {
                        assert_eq!(refused_path, path);
                        assert_eq!(entry, SECOND_INDEX_IN_HOSTS + 1);
                        assert_eq!(field, "host relay");
                        assert_eq!(accepted, AcceptedValue::RelayUrl);
                    }
                    other => panic!("{bytes} bytes: {other}"),
                }
            }
        }
    }

    fn network(hosts: Vec<Host>) -> NetworkConfig {
        NetworkConfig {
            secret: hex_key('5'),
            owner: hex_key('6'),
            hosts,
        }
    }

    const RELAY_OF_LARGER_TS_CASES: u64 = 60;
    const DRAWN_TS_VALUES: NonZeroU64 = NonZeroU64::new(4).unwrap();
    const FILE_RELAY: &str = "https://file/";
    const HELD_RELAY: &str = "https://held/";

    fn drawn_ts(draws: &mut crate::seeded_draws::Draws) -> Option<u64> {
        match draws.below(DRAWN_TS_VALUES) {
            0 => None,
            value => Some(value),
        }
    }

    /// Spec 3.3: a rewrite keeps the relay of the record with the larger `ts`, the held record's on a tie.
    #[test]
    fn rewrite_keeps_the_relay_of_the_record_with_the_larger_ts_the_held_records_on_a_tie() {
        let directory = scratch_directory("relay-of-larger-ts");
        for case in 0..RELAY_OF_LARGER_TS_CASES {
            let mut draws = crate::seeded_draws::Draws::seeded(case);
            let file_ts = drawn_ts(&mut draws);
            let held_ts = drawn_ts(&mut draws);
            let path = directory.join(format!("net-{case}.toml"));
            network(vec![learned(
                host_key(b'a'),
                FILE_RELAY,
                file_ts,
                NOW_MILLIS,
            )])
            .rewrite(&path, NOW_SECONDS)
            .unwrap();
            let held = network(vec![learned(
                host_key(b'a'),
                HELD_RELAY,
                held_ts,
                NOW_MILLIS,
            )]);

            let merged = held.rewrite(&path, NOW_SECONDS).unwrap();

            let expected_relay = if file_ts > held_ts {
                FILE_RELAY
            } else {
                HELD_RELAY
            };
            assert_eq!(
                merged.hosts[0].relay, expected_relay,
                "case {case}: {file_ts:?} against {held_ts:?}"
            );
            assert_eq!(merged.hosts[0].ts, file_ts.max(held_ts), "case {case}");
        }
    }

    /// Spec 3.3: a rewrite merges a concurrent writer's extra host, the larger ts and the later heard.
    #[test]
    fn rewrite_unions_hosts_and_takes_larger_ts_and_later_heard() {
        let directory = scratch_directory("merge");
        let path = directory.join("net.toml");
        let on_disk = network(vec![
            learned(host_key(b'a'), "https://a/", Some(5), heard_before(10)),
            learned(host_key(b'b'), "https://b/", Some(8), heard_before(40)),
            learned(host_key(b'c'), "https://c/", Some(7), heard_before(20)),
        ]);
        on_disk.rewrite(&path, NOW_SECONDS).unwrap();
        let held = network(vec![
            learned(host_key(b'a'), "https://a/", Some(9), heard_before(50)),
            learned(host_key(b'b'), "https://b/", Some(4), heard_before(5)),
            learned(host_key(b'd'), "https://m/", Some(3), heard_before(30)),
        ]);

        let merged = held.rewrite(&path, NOW_SECONDS).unwrap();

        let mut expected_hosts = vec![
            learned(host_key(b'a'), "https://a/", Some(9), heard_before(10)),
            learned(host_key(b'b'), "https://b/", Some(8), heard_before(5)),
            learned(host_key(b'c'), "https://c/", Some(7), heard_before(20)),
            learned(host_key(b'd'), "https://m/", Some(3), heard_before(30)),
        ];
        expected_hosts.sort_by_key(|host| host.id);
        let expected = network(expected_hosts);
        assert_eq!(merged, expected);
        assert_eq!(NetworkConfig::load(&path).unwrap(), expected);
    }

    /// Spec 3.1, 3.3 and 3.14: a learned host heard more than 30 days of milliseconds ago is dropped, one heard exactly 30 days ago and a configured host stay.
    #[test]
    fn rewrite_drops_expired_learned_hosts_and_keeps_configured_ones() {
        let directory = scratch_directory("expiry");
        let path = directory.join("net.toml");
        let held = network(vec![
            learned(
                host_key(b'1'),
                "https://s/",
                Some(1),
                heard_before(LEARNED_HOST_EXPIRY_MILLIS + 1),
            ),
            learned(
                host_key(b'2'),
                "https://b/",
                Some(2),
                heard_before(LEARNED_HOST_EXPIRY_MILLIS),
            ),
            Host {
                id: host_key(b'3'),
                relay: "https://k/".to_owned(),
                ts: Some(3),
                origin: HostOrigin::Configured,
            },
        ]);

        let written = held.rewrite(&path, NOW_SECONDS).unwrap();

        let ids: BTreeSet<wire::WirePublicKey> = written.hosts.iter().map(|host| host.id).collect();
        assert_eq!(ids, BTreeSet::from([host_key(b'2'), host_key(b'3')]));
        assert_eq!(NetworkConfig::load(&path).unwrap(), written);
    }

    /// Spec 3.3: a host configured on one side stays configured when the other side learned it.
    #[test]
    fn rewrite_keeps_a_host_configured_when_either_side_holds_it_configured() {
        let owner_configured = Host {
            id: host_key(b'a'),
            relay: "https://a/".to_owned(),
            ts: Some(1),
            origin: HostOrigin::Configured,
        };
        let learned_recently = learned(host_key(b'a'), "https://a/", Some(1), NOW_MILLIS);
        let learned_long_ago = learned(
            host_key(b'a'),
            "https://a/",
            Some(1),
            heard_before(LEARNED_HOST_EXPIRY_MILLIS + 5),
        );
        let sides = [
            ("configured-on-disk", &owner_configured, &learned_long_ago),
            ("configured-held", &learned_recently, &owner_configured),
        ];
        for (name, on_disk, held) in sides {
            let directory = scratch_directory(name);
            let path = directory.join("net.toml");
            network(vec![on_disk.clone()])
                .rewrite(&path, NOW_SECONDS)
                .unwrap();

            let merged = network(vec![held.clone()])
                .rewrite(&path, NOW_SECONDS)
                .unwrap();

            assert_eq!(
                merged.hosts,
                std::slice::from_ref(&owner_configured),
                "{name}"
            );
        }
    }

    /// Spec 3.3: the file is 0600 after a rewrite, also when it existed with a looser mode.
    #[test]
    fn rewrite_leaves_the_file_owner_only() {
        let directory = scratch_directory("mode");
        let path = directory.join("net.toml");
        let held = network(vec![learned(
            host_key(b'a'),
            "https://a/",
            Some(1),
            NOW_MILLIS,
        )]);
        held.rewrite(&path, NOW_SECONDS).unwrap();
        fs::set_permissions(&path, Permissions::from_mode(GROUP_READABLE_FILE_MODE)).unwrap();

        held.rewrite(&path, NOW_SECONDS).unwrap();

        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & PERMISSION_BITS_MASK, OWNER_ONLY_FILE_MODE);
    }

    /// Spec 3.3: the file is 0600 after a rewrite whatever the umask, also when the umask clears the owner's read bit.
    #[test]
    fn rewrite_leaves_the_file_owner_only_under_a_umask_that_clears_the_owners_read_bit() {
        if let Some(directory) = scratch::directory_handed_by_parent() {
            network(vec![learned(
                host_key(b'a'),
                "https://a/",
                Some(1),
                NOW_MILLIS,
            )])
            .rewrite(&directory.join("net.toml"), NOW_SECONDS)
            .unwrap();
            return;
        }
        let directory = scratch_directory("mode-under-umask");

        scratch::rerun_under_umask(
            rewrite_leaves_the_file_owner_only_under_a_umask_that_clears_the_owners_read_bit,
            scratch::OWNER_READ_CLEARING_UMASK,
            &directory,
        );

        let mode = fs::metadata(directory.join("net.toml"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & PERMISSION_BITS_MASK, OWNER_ONLY_FILE_MODE);
    }

    /// Spec 3.3: a rewrite renames a temporary file over the old one and leaves nothing beside it.
    #[test]
    fn rewrite_leaves_only_the_configuration_file() {
        let directory = scratch_directory("atomic");
        let path = directory.join("net.toml");

        network(vec![learned(
            host_key(b'a'),
            "https://a/",
            Some(1),
            NOW_MILLIS,
        )])
        .rewrite(&path, NOW_SECONDS)
        .unwrap();

        let names: Vec<_> = fs::read_dir(&directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["net.toml"]);
    }

    /// Conventions interfaces-and-refusals: an unknown key at either level is refused at load.
    #[test]
    fn load_refuses_an_unknown_key() {
        let directory = scratch_directory("unknown-key");
        let top_level = directory.join("top.toml");
        let in_host = directory.join("host.toml");
        fs::write(
            &top_level,
            "secret = \"s\"\nowner = \"o\"\nhosts = []\nextra = 1\n",
        )
        .unwrap();
        fs::write(
            &in_host,
            "secret = \"s\"\nowner = \"o\"\nhosts = [{ id = \"a\", relay = \"r\", extra = 1 }]\n",
        )
        .unwrap();

        assert!(matches!(
            NetworkConfig::load(&top_level),
            Err(ConfigError::Malformed { .. })
        ));
        assert!(matches!(
            NetworkConfig::load(&in_host),
            Err(ConfigError::Malformed { .. })
        ));
    }

    #[test]
    fn a_file_whose_last_host_was_deleted_by_hand_is_refused_with_the_line_to_write() {
        let directory = scratch_directory("no-hosts-field");
        let file = directory.join("lab.toml");
        fs::write(&file, "secret = \"s\"\nowner = \"o\"\n").unwrap();

        assert_eq!(
            NetworkConfig::load(&file).unwrap_err().to_string(),
            format!(
                "{}: not a valid network configuration at line 1, column 1: the field `hosts` is missing: for a network without a host, add the line `hosts = []`",
                file.display()
            )
        );
    }

    const CHOSEN_SECRET: &str = "c0ffee5ec2e7c0ffee5ec2e7c0ffee5ec2e7c0ffee5ec2e7c0ffee5ec2e7c0ff";

    fn rendered_with_its_sources(refusal: &ConfigError) -> String {
        use std::fmt::Write as _;
        let mut rendered = format!("{refusal}\n{refusal:?}");
        let mut source = std::error::Error::source(refusal);
        while let Some(cause) = source {
            write!(rendered, "\n{cause}\n{cause:?}").unwrap();
            source = cause.source();
        }
        rendered
    }

    struct MalformedFile {
        name: &'static str,
        names_what_is_wrong: fn(&ConfigError) -> bool,
        text: String,
    }

    fn malformed_on_line(refusal: &ConfigError, line: usize) -> Option<&MalformedProblem> {
        match refusal {
            ConfigError::Malformed {
                position: Some(position),
                problem,
                ..
            } if position.line == line => Some(problem),
            ConfigError::Malformed { .. }
            | ConfigError::Read { .. }
            | ConfigError::Write { .. }
            | ConfigError::Unserializable(_)
            | ConfigError::InvalidField { .. }
            | ConfigError::InvalidHost { .. } => None,
        }
    }

    fn files_each_holding_the_chosen_secret() -> [MalformedFile; 7] {
        let owner = hex_key('b');
        let id = host_id(b'c');
        let second_id = host_id(b'd');
        let network_secret = hex_key('a');
        [
            MalformedFile {
                name: "missing-field",
                names_what_is_wrong: |refusal| {
                    matches!(
                        malformed_on_line(refusal, 1),
                        Some(MalformedProblem::MissingField { .. })
                    )
                },
                text: format!("secret = \"{CHOSEN_SECRET}\"\nowner = \"{owner}\"\n"),
            },
            MalformedFile {
                name: "wrong-type",
                names_what_is_wrong: |refusal| {
                    matches!(
                        malformed_on_line(refusal, 3),
                        Some(MalformedProblem::WrongValue { .. })
                    )
                },
                text: format!(
                    "secret = \"{CHOSEN_SECRET}\"\nowner = \"{owner}\"\nhosts = [{{ id = \"{id}\", relay = \"{VALID_RELAY}\", ts = \"{CHOSEN_SECRET}\" }}]\n"
                ),
            },
            MalformedFile {
                name: "unknown-key",
                names_what_is_wrong: |refusal| {
                    matches!(
                        malformed_on_line(refusal, 4),
                        Some(MalformedProblem::UnknownKey { .. })
                    )
                },
                text: format!(
                    "secret = \"{CHOSEN_SECRET}\"\nowner = \"{owner}\"\nhosts = []\n{CHOSEN_SECRET} = 1\n"
                ),
            },
            MalformedFile {
                name: "syntax-on-the-secret-line",
                names_what_is_wrong: |refusal| {
                    matches!(
                        malformed_on_line(refusal, 1),
                        Some(MalformedProblem::NotToml)
                    )
                },
                text: format!("secret = \"{CHOSEN_SECRET}\nowner = \"{owner}\"\nhosts = []\n"),
            },
            MalformedFile {
                name: "bad-key-text",
                names_what_is_wrong: |refusal| {
                    matches!(
                        refusal,
                        ConfigError::InvalidField {
                            field: "secret",
                            accepted: AcceptedValue::HexKey,
                            ..
                        }
                    )
                },
                text: format!("secret = \"{CHOSEN_SECRET}0\"\nowner = \"{owner}\"\nhosts = []\n"),
            },
            MalformedFile {
                name: "secret-pasted-as-a-host-id",
                names_what_is_wrong: |refusal| {
                    refusal.to_string().ends_with(
                        "the host id of entry 2 in hosts must be 64 lowercase hexadecimal characters",
                    )
                },
                text: format!(
                    "secret = \"{network_secret}\"\nowner = \"{owner}\"\nhosts = [{{ id = \"{id}\", relay = \"{VALID_RELAY}\" }}, {{ id = \"{CHOSEN_SECRET}0\", relay = \"{VALID_RELAY}\" }}]\n"
                ),
            },
            MalformedFile {
                name: "secret-pasted-as-a-host-relay",
                names_what_is_wrong: |refusal| {
                    refusal.to_string().ends_with(
                        "the host relay of entry 2 in hosts must be an https URL of at most 128 bytes",
                    )
                },
                text: format!(
                    "secret = \"{network_secret}\"\nowner = \"{owner}\"\nhosts = [{{ id = \"{id}\", relay = \"{VALID_RELAY}\" }}, {{ id = \"{second_id}\", relay = \"{CHOSEN_SECRET}\" }}]\n"
                ),
            },
        ]
    }

    /// Conventions interfaces-and-refusals and spec 3.3: a refusal at load names the file and what is wrong, never anything the file holds.
    #[test]
    fn load_refusal_never_quotes_the_configuration_file() {
        let directory = scratch_directory("never-quoted");

        for file in files_each_holding_the_chosen_secret() {
            let path = directory.join(format!("{}.toml", file.name));
            fs::write(&path, &file.text).unwrap();

            let refusal = NetworkConfig::load(&path).unwrap_err();

            let rendered = rendered_with_its_sources(&refusal);
            assert!(
                !rendered.contains(CHOSEN_SECRET),
                "{}: {rendered}",
                file.name
            );
            assert!(
                rendered.contains(&path.display().to_string()),
                "{}: {rendered}",
                file.name
            );
            assert!(
                (file.names_what_is_wrong)(&refusal),
                "{}: {refusal}",
                file.name
            );
        }
    }

    /// Spec 3.3: a rewrite over a malformed file refuses and leaves the file as it was.
    #[test]
    fn rewrite_refuses_a_malformed_file_and_leaves_it_untouched() {
        let directory = scratch_directory("malformed");
        let path = directory.join("net.toml");
        fs::write(&path, "secret = ").unwrap();

        let outcome = network(vec![]).rewrite(&path, NOW_SECONDS);

        assert!(matches!(outcome, Err(ConfigError::Malformed { .. })));
        assert_eq!(fs::read_to_string(&path).unwrap(), "secret = ");
    }

    /// Spec 3.3: two processes rewriting the same content at once both succeed.
    #[test]
    fn rewrite_by_concurrent_writers_of_the_same_content_all_succeed() {
        let directory = scratch_directory("concurrent");
        let path = directory.join("net.toml");
        let held = network(vec![learned(
            host_key(b'a'),
            "https://a/",
            Some(1),
            NOW_MILLIS,
        )]);

        for _round in 0..CONCURRENT_ROUNDS {
            std::thread::scope(|scope| {
                let mut writers = Vec::new();
                for _writer in 0..CONCURRENT_WRITERS {
                    writers.push(scope.spawn(|| held.rewrite(&path, NOW_SECONDS)));
                }
                for writer in writers {
                    assert_eq!(writer.join().unwrap().unwrap(), held);
                }
            });
        }
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 1);
    }

    fn configuration_text(secret: &str, owner: &str, id: &str, relay: &str) -> String {
        format!(
            "secret = \"{secret}\"\nowner = \"{owner}\"\nhosts = [{{ id = \"{id}\", relay = \"{relay}\" }}]\n"
        )
    }

    /// Spec 3.1 and 3.3: load refuses a secret or owner of the wrong shape, naming the field and the accepted set.
    #[test]
    fn load_refuses_a_secret_or_owner_of_the_wrong_shape() {
        let directory = scratch_directory("shapes");
        let refused_cases = [
            (hex_key('a').to_uppercase(), hex_key('b'), "secret"),
            ("abc".to_owned(), hex_key('b'), "secret"),
            (hex_key('a'), String::new(), "owner"),
        ];

        for (index, (secret, owner, field)) in refused_cases.into_iter().enumerate() {
            let path = directory.join(format!("case-{index}.toml"));
            fs::write(
                &path,
                configuration_text(&secret, &owner, &host_id(b'c'), VALID_RELAY),
            )
            .unwrap();

            let refusal = NetworkConfig::load(&path).unwrap_err();

            assert!(
                matches!(
                    refusal,
                    ConfigError::InvalidField { field: refused, accepted: AcceptedValue::HexKey, .. }
                        if refused == field
                ),
                "case {index}: {refusal}"
            );
        }
    }

    /// Spec 3.1, 3.3 and 3.14: load refuses a host whose id is no lowercase hex key or whose relay is no https URL within the limit, naming its entry and never its text.
    #[test]
    fn load_refuses_a_host_whose_id_or_relay_is_refused_naming_its_entry() {
        let directory = scratch_directory("host-shapes");
        let long_relay = format!("https://{}/", "r".repeat(MAX_RELAY_URL_BYTES));
        let refused_cases = [
            (
                "g".repeat(HEX_CHARS_PER_KEY),
                VALID_RELAY.to_owned(),
                "host id",
                AcceptedValue::HexKey,
            ),
            (
                host_id(b'c').to_uppercase(),
                VALID_RELAY.to_owned(),
                "host id",
                AcceptedValue::HexKey,
            ),
            (
                host_id(b'c'),
                "http://relay.example/".to_owned(),
                "host relay",
                AcceptedValue::RelayUrl,
            ),
            (
                host_id(b'c'),
                "not a url".to_owned(),
                "host relay",
                AcceptedValue::RelayUrl,
            ),
            (
                host_id(b'c'),
                long_relay,
                "host relay",
                AcceptedValue::RelayUrl,
            ),
        ];

        for (index, (id, relay, field, accepted)) in refused_cases.into_iter().enumerate() {
            let path = directory.join(format!("case-{index}.toml"));
            fs::write(
                &path,
                configuration_text(&hex_key('a'), &hex_key('b'), &id, &relay),
            )
            .unwrap();

            let refusal = NetworkConfig::load(&path).unwrap_err();

            assert!(
                matches!(
                    &refusal,
                    ConfigError::InvalidHost { entry: 1, field: refused, accepted: set, .. }
                        if *refused == field && *set == accepted
                ),
                "case {index}: {refusal}"
            );
            assert!(
                !rendered_with_its_sources(&refusal).contains(&id),
                "case {index}: {refusal}"
            );
        }
    }

    /// Spec 3.1 and 3.3: the refusal message renders the accepted set from the limits that enforce it.
    #[test]
    fn refusal_message_names_the_enforced_limits() {
        let directory = scratch_directory("message");
        let path = directory.join("net.toml");
        let mut held = network(vec![learned(
            host_key(b'a'),
            "http://insecure/",
            None,
            NOW_MILLIS,
        )]);
        held.secret = "short".to_owned();
        let secret_refusal = held.rewrite(&path, NOW_SECONDS).unwrap_err().to_string();
        held.secret = hex_key('5');
        let relay_refusal = held.rewrite(&path, NOW_SECONDS).unwrap_err().to_string();

        assert!(secret_refusal.contains(&format!("{HEX_CHARS_PER_KEY} lowercase hexadecimal")));
        assert!(secret_refusal.contains("secret must be"));
        assert!(relay_refusal.contains(&format!("{MAX_RELAY_URL_BYTES} bytes")));
        assert!(relay_refusal.contains(RELAY_URL_SCHEME));
    }

    /// Spec 3.3: a rewrite refuses a held configuration of the wrong shape before writing anything.
    #[test]
    fn rewrite_refuses_a_held_configuration_of_the_wrong_shape() {
        let directory = scratch_directory("held-shape");
        let path = directory.join("net.toml");
        let mut held = network(vec![]);
        held.secret = "short".to_owned();

        let outcome = held.rewrite(&path, NOW_SECONDS);

        assert!(matches!(outcome, Err(ConfigError::InvalidField { .. })));
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 0);
    }

    /// Spec 3.3: a rewrite creates the file when none exists.
    #[test]
    fn rewrite_creates_a_missing_file() {
        let directory = scratch_directory("missing");
        let path = directory.join("net.toml");

        let configuration = network(vec![learned(
            host_key(b'a'),
            "https://a/",
            None,
            NOW_MILLIS,
        )]);

        configuration.rewrite(&path, NOW_SECONDS).unwrap();

        assert_eq!(NetworkConfig::load(&path).unwrap(), configuration);
    }

    /// Spec 3.3: a refusal to read and a refusal to write each carry the file system's own error as their source.
    #[test]
    fn a_failed_read_and_a_failed_write_each_chain_to_the_file_systems_error() {
        let directory = scratch_directory("io-chain");
        let unreadable = directory.join("absent.toml");
        let unwritable = directory.join("absent-directory").join("net.toml");

        let read_refusal = NetworkConfig::load(&unreadable).unwrap_err();
        let write_refusal = network(Vec::new())
            .rewrite(&unwritable, NOW_SECONDS)
            .unwrap_err();

        assert!(matches!(read_refusal, ConfigError::Read { .. }));
        assert!(matches!(write_refusal, ConfigError::Write { .. }));
        for refusal in [&read_refusal, &write_refusal] {
            let source = std::error::Error::source(refusal).unwrap();
            let io_error = source.downcast_ref::<io::Error>().unwrap();
            assert_eq!(io_error.kind(), io::ErrorKind::NotFound);
        }
    }

    /// Spec 3.3: no `Debug` text of a network secret or of the configuration that holds it carries the secret, in hexadecimal of either case or as a list of byte values.
    #[test]
    fn the_debug_text_of_a_network_secret_and_of_its_configuration_never_carries_the_secret_spec_3_3()
     {
        for case in 0..SECRET_DEBUG_CASES {
            let mut draws = crate::seeded_draws::Draws::seeded(case);
            let secret_bytes: [u8; KEY_LEN] = std::array::from_fn(|_| draws.byte());
            let secret_hex = data_encoding::HEXLOWER.encode(&secret_bytes);
            let configuration = NetworkConfig {
                secret: secret_hex.clone(),
                owner: host_id(b'o'),
                hosts: Vec::new(),
            };
            let invitation = wire::Invitation {
                v: wire::Version::CURRENT,
                network: String::new(),
                secret: crate::crypto::NetworkSecret::from_bytes(secret_bytes),
                owner: wire::WirePublicKey::from_bytes([0; KEY_LEN]),
                hosts: Vec::new(),
            };
            let join_command = crate::cli::network::NetworkCommand::Join {
                invitation: invitation.clone(),
            };
            let debug_texts = [
                format!("{configuration:?}"),
                format!("{invitation:?}"),
                format!("{join_command:?}"),
                format!(
                    "{:?}",
                    crate::crypto::NetworkSecret::from_bytes(secret_bytes)
                ),
            ];
            let carried_forms = text_forms_of(&secret_bytes);

            for text in &debug_texts {
                for form in &carried_forms {
                    assert!(!text.contains(form), "case {case}: {text}");
                }
            }
        }
    }
}
