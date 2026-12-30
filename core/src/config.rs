use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use data_encoding::HEXLOWER;
use estafette_trace::Variable;
use iroh::RelayUrl;
use serde::{Deserialize, Serialize};

use crate::clock::MILLIS_PER_SECOND;
use crate::crypto::KEY_LEN;
use crate::handle::Handle;
use crate::keys::{HEX_CHARS_PER_KEY, render_key_bytes};
use crate::wire::{self, MAX_RELAY_URL_BYTES};

const HIDDEN_SECRET_DEBUG_TEXT: &str = "..";
pub const SECRET_FIELD: &str = "secret";
pub const OWNER_FIELD: &str = "owner";
const MILLIS_PER_DAY: u64 = 24 * 60 * 60 * MILLIS_PER_SECOND;
/// How many days a host that a session learned is kept after it was last heard.
pub const LEARNED_HOST_EXPIRY_DAYS: u64 = 30;
pub const LEARNED_HOST_EXPIRY_MILLIS: u64 = LEARNED_HOST_EXPIRY_DAYS * MILLIS_PER_DAY;
const RELAY_URL_SCHEME: &str = "https";
const HOST_RELAY_FIELD: &str = "host relay";
pub const HOST_ID_FIELD: &str = "host id";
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

/// The relays of one host that two configurations name differently: the one it stays at and the other's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostAtTwoRelays {
    pub stays: String,
    pub other: String,
}

/// The hosts of the network that the invitation in the variable names at other relays than those they stay at until the command moves them, told to a person whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvitedHostsNotMoved {
    pub variable: Variable,
    pub network: Handle,
    pub hosts: Vec<HostAtTwoRelays>,
    pub moving_command: String,
}

impl fmt::Display for InvitedHostsNotMoved {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            variable,
            network,
            hosts,
            moving_command,
        } = self;
        let relays: Vec<String> = hosts
            .iter()
            .map(|host| format!("{} stays, not {}", host.stays, host.other))
            .collect();
        write!(
            formatter,
            "the invitation in {variable} names a host of network {network} at another domain than the keeper, and the keeper's is used, since nothing tells which is newer: {}. If the host has moved, `{moving_command}` changes it there",
            relays.join(", and "),
            network = network.as_str()
        )
    }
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

/// A refusal of the text of a network's configuration, naming the path or the thing that it was read from.
#[derive(Debug)]
pub enum ConfigError {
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

impl Host {
    /// The host at the relay as an operator configures it: no record of it accepted yet, and never expiring.
    #[must_use]
    pub fn configured(id: wire::WirePublicKey, relay: &wire::WireRelayUrl) -> Self {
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
    /// Reads and validates the text of a network, naming the path or the thing that it was read from where it is refused.
    ///
    /// # Errors
    /// Returns a `ConfigError` when the text is not a valid network configuration.
    pub fn of_text(path: &Path, text: &str) -> Result<Self, ConfigError> {
        parse(path, text)
    }

    /// The hosts of the standing configuration and of this one, combined host by host, without the learned hosts that expired.
    #[must_use]
    pub fn hosts_merged_into(&self, standing: &Self, now_unix_seconds: u64) -> Vec<Host> {
        self.merged_with(Some(standing.clone()))
            .without_expired_hosts(UnixMillis::at_unix_second(now_unix_seconds))
            .hosts
    }

    /// Whether the other configuration is of the same network, which its secret and its owner make it, whatever hosts each names.
    #[must_use]
    pub fn is_of_the_same_network_as(&self, other: &Self) -> bool {
        (&self.secret, &self.owner) == (&other.secret, &other.owner)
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
    ///
    /// # Errors
    /// Returns a `ConfigError` naming the malformed field.
    pub fn validate(&self, path: &Path) -> Result<(), ConfigError> {
        require_secret_and_owner(path, &self.secret, &self.owner)?;
        for (index_in_hosts, host) in self.hosts.iter().enumerate() {
            host.validate_relay(index_in_hosts, path)?;
        }
        Ok(())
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

#[cfg(test)]
mod tests {
    use iroh::SecretKey;

    use super::*;
    use crate::crypto::KEY_LEN;
    use crate::keys::render_public_key;
    use crate::secret_leak_forms::{SECRET_DEBUG_CASES, text_forms_of};

    /// Where the texts of these tests are said to stand, which a refusal names.
    const TOLD_BY: &str = "told by anna";

    /// The network that the text tells of.
    fn read(text: &str) -> Result<NetworkConfig, ConfigError> {
        NetworkConfig::of_text(Path::new(TOLD_BY), text)
    }

    const SECOND_INDEX_IN_HOSTS: usize = 1;

    const VALID_RELAY: &str = "https://relay.example/";

    fn hex_key(digit: char) -> String {
        digit.to_string().repeat(HEX_CHARS_PER_KEY)
    }

    fn host_id(seed: u8) -> String {
        render_public_key(&SecretKey::from_bytes(&[seed; KEY_LEN]).public())
    }

    fn host_key(seed: u8) -> wire::WirePublicKey {
        wire::WirePublicKey::from(SecretKey::from_bytes(&[seed; KEY_LEN]).public())
    }

    /// Spec 3.4 and 3.6: a relay is a wire relay URL only up to the limit, and over it names the host's entry and its relay field.
    #[test]
    fn wire_relay_accepts_the_limit_and_refuses_one_byte_over_naming_the_entry() {
        let path = Path::new(TOLD_BY);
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
                    other => panic!("{bytes} bytes: {}", told(&other)),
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

    /// Conventions interfaces-and-refusals: an unknown key at either level is refused at load.
    #[test]
    fn load_refuses_an_unknown_key() {
        for text in [
            "secret = \"s\"\nowner = \"o\"\nhosts = []\nextra = 1\n",
            "secret = \"s\"\nowner = \"o\"\nhosts = [{ id = \"a\", relay = \"r\", extra = 1 }]\n",
        ] {
            assert!(
                matches!(read(text), Err(ConfigError::Malformed { .. })),
                "{text}"
            );
        }
    }

    #[test]
    fn a_file_whose_last_host_was_deleted_by_hand_is_refused_with_the_line_to_write() {
        assert_eq!(
            told(&read("secret = \"s\"\nowner = \"o\"\n").unwrap_err()),
            format!(
                "{TOLD_BY}: not a valid network configuration at line 1, column 1: the field `hosts` is missing: for a network without a host, add the line `hosts = []`"
            )
        );
    }

    const CHOSEN_SECRET: &str = "c0ffee5ec2e7c0ffee5ec2e7c0ffee5ec2e7c0ffee5ec2e7c0ffee5ec2e7c0ff";

    /// The refusal as estafette tells it.
    fn told(refusal: &ConfigError) -> String {
        refusal.to_string()
    }

    fn told_and_debugged(refusal: &ConfigError) -> String {
        format!("{}\n{refusal:?}", told(refusal))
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
                    told(refusal).ends_with(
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
                    told(refusal).ends_with(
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
        for file in files_each_holding_the_chosen_secret() {
            let refusal = read(&file.text).unwrap_err();

            let rendered = told_and_debugged(&refusal);
            assert!(
                !rendered.contains(CHOSEN_SECRET),
                "{}: {rendered}",
                file.name
            );
            assert!(rendered.contains(TOLD_BY), "{}: {rendered}", file.name);
            assert!(
                (file.names_what_is_wrong)(&refusal),
                "{}: {}",
                file.name,
                told(&refusal)
            );
        }
    }

    fn configuration_text(secret: &str, owner: &str, id: &str, relay: &str) -> String {
        format!(
            "secret = \"{secret}\"\nowner = \"{owner}\"\nhosts = [{{ id = \"{id}\", relay = \"{relay}\" }}]\n"
        )
    }

    /// Spec 3.1 and 3.3: load refuses a secret or owner of the wrong shape, naming the field and the accepted set.
    #[test]
    fn load_refuses_a_secret_or_owner_of_the_wrong_shape() {
        let refused_cases = [
            (hex_key('a').to_uppercase(), hex_key('b'), "secret"),
            ("abc".to_owned(), hex_key('b'), "secret"),
            (hex_key('a'), String::new(), "owner"),
        ];

        for (index, (secret, owner, field)) in refused_cases.into_iter().enumerate() {
            let text = configuration_text(&secret, &owner, &host_id(b'c'), VALID_RELAY);

            let refusal = read(&text).unwrap_err();

            assert!(
                matches!(
                    refusal,
                    ConfigError::InvalidField { field: refused, accepted: AcceptedValue::HexKey, .. }
                        if refused == field
                ),
                "case {index}: {}",
                told(&refusal)
            );
        }
    }

    /// Spec 3.1, 3.3 and 3.14: load refuses a host whose id is no lowercase hex key or whose relay is no https URL within the limit, naming its entry and never its text.
    #[test]
    fn load_refuses_a_host_whose_id_or_relay_is_refused_naming_its_entry() {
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
            let text = configuration_text(&hex_key('a'), &hex_key('b'), &id, &relay);

            let refusal = read(&text).unwrap_err();

            assert!(
                matches!(
                    &refusal,
                    ConfigError::InvalidHost { entry: 1, field: refused, accepted: set, .. }
                        if *refused == field && *set == accepted
                ),
                "case {index}: {}",
                told(&refusal)
            );
            assert!(
                !told_and_debugged(&refusal).contains(&id),
                "case {index}: {}",
                told(&refusal)
            );
        }
    }

    /// Spec 3.1 and 3.3: the refusal message renders the accepted set from the limits that enforce it.
    #[test]
    fn refusal_message_names_the_enforced_limits() {
        let path = Path::new(TOLD_BY);
        let mut held = network(vec![Host {
            id: host_key(b'a'),
            relay: "http://insecure/".to_owned(),
            ts: None,
            origin: HostOrigin::Configured,
        }]);
        held.secret = "short".to_owned();
        let secret_refusal = told(&held.validate(path).unwrap_err());
        held.secret = hex_key('5');
        let relay_refusal = told(&held.validate(path).unwrap_err());

        assert!(secret_refusal.contains(&format!("{HEX_CHARS_PER_KEY} lowercase hexadecimal")));
        assert!(secret_refusal.contains("secret must be"));
        assert!(relay_refusal.contains(&format!("{MAX_RELAY_URL_BYTES} bytes")));
        assert!(relay_refusal.contains(RELAY_URL_SCHEME));
    }

    /// Spec 3.3: no `Debug` text of a network secret or of the configuration that holds it carries the secret in any of its text forms.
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
            let debug_texts = [
                format!("{configuration:?}"),
                format!("{invitation:?}"),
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
