//! A network's file: read, written over in one step to every other writer of it, and refused where it is gone or of another network.

use std::fmt;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use estafette::cli::handed_invitation::public_key_of;
use estafette::cli::lines::add_host_command;
use estafette::clock::MILLIS_PER_SECOND;
use estafette::config::{
    ConfigError, HOST_ID_FIELD, Host, HostOrigin, NetworkConfig, OWNER_FIELD, SECRET_FIELD,
    host_relay_url,
};
use estafette::dirs::OperatingSystemFilesystem;
use estafette::handle::Handle;
use estafette::keys::{KeyError, parse_public_key};
use estafette::program::{join_network_command, network_command};
use estafette_private_entry::write_atomically_where;
use iroh::PublicKey;

use crate::free_directory::LockedDirectory;
use crate::in_the_way::{FileTextReader, LinkToNothing, told_with_its_act};
use crate::kept_directories::network_config_file_name;
use crate::network_commands::NetworkFilesystem;
use crate::refusal::Refusal;
use crate::removed_hosts::RemovedHosts;

/// The time by which a network's file is dated, in seconds since the Unix epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnixSeconds(u64);

impl UnixSeconds {
    /// What the clock reads now.
    ///
    /// # Errors
    /// Refuses a clock that reads a time before the epoch.
    pub fn at(now: SystemTime) -> Result<Self, Refusal> {
        now.duration_since(UNIX_EPOCH)
            .map(|since| Self(since.as_secs()))
            .map_err(|_before_epoch| Refusal::ClockBeforeUnixEpoch)
    }
}

/// A clock for a wait that holds its thread, read for the instant now and paused on.
pub trait BlockingClock {
    /// The instant the clock reads now.
    fn now(&self) -> std::time::Instant;

    /// Holds the thread for the span.
    fn pause(&self, span: Duration);
}

/// The system's monotonic clock, for a wait that holds its thread.
#[derive(Debug, Clone, Copy)]
pub struct ThreadClock;

impl BlockingClock for ThreadClock {
    fn now(&self) -> std::time::Instant {
        std::time::Instant::now()
    }

    fn pause(&self, span: Duration) {
        std::thread::sleep(span);
    }
}

/// What is said of a network's file whose lock another program holds.
pub const HELD_BY_ANOTHER: &str = "another program holds the file";

/// What is said of a network's file that no longer stood at its path right before it was written.
const REPLACED_OR_MOVED_AWAY: &str = "the network's file was replaced or moved away meanwhile";

/// How long a command waits in all for a network's file whose lock another program holds.
pub const COMMAND_LOCK_WAIT: Duration = Duration::from_millis(1000);

/// The pause between two tries for the lock of a network's file.
const LOCK_RETRY_PAUSE: Duration = Duration::from_millis(10);

/// Whether adding a host replaced the relay of a host the configuration already named.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayChange {
    Replaced,
    NotReplaced,
}

/// How many days a host that a session learned is kept after it was last heard.
pub const LEARNED_HOST_EXPIRY_DAYS: u64 = 30;
const MILLIS_PER_DAY: u64 = 24 * 60 * 60 * MILLIS_PER_SECOND;
const LEARNED_HOST_EXPIRY_MILLIS: u64 = LEARNED_HOST_EXPIRY_DAYS * MILLIS_PER_DAY;

/// The hosts of the standing configuration and of the other, combined host by host, without the removed ones, whose word counts on neither side, and without the learned hosts that expired.
///
/// # Errors
/// Returns `NoHostLeft` where the removed hosts leave none.
pub fn hosts_merged_into(
    standing: &NetworkConfig,
    config: &NetworkConfig,
    removed: &RemovedHosts,
    UnixSeconds(now): UnixSeconds,
) -> Result<Vec<Host>, NetworkFileError> {
    let now_millis = now.saturating_mul(MILLIS_PER_SECOND);
    let mut hosts = removed
        .left_out_of(config)
        .merged_with(Some(&removed.left_out_of(standing)))
        .hosts;
    hosts.retain(|host| !is_expired_learned_host(host, now_millis));
    removed.require_a_host_left(&hosts, standing.hosts.iter().chain(&config.hosts))?;
    Ok(hosts)
}

/// Whether the host was learned from a peer and was last heard longer ago than the learned-host expiry.
const fn is_expired_learned_host(host: &Host, now_millis: u64) -> bool {
    match host.origin {
        HostOrigin::Configured => false,
        HostOrigin::Learned { heard } => {
            now_millis.saturating_sub(heard.0) > LEARNED_HOST_EXPIRY_MILLIS
        }
    }
}

/// The command that makes the network, as it is typed.
pub fn create_network_command(network: &str) -> String {
    network_command(&format!("create {network}"))
}

/// Writes that no network of the name is here, and every way that the program has to get one.
pub fn write_no_network_here(formatter: &mut fmt::Formatter<'_>, network: &str) -> fmt::Result {
    write!(
        formatter,
        "there is no network {network} here: {} makes it, {} joins one",
        create_network_command(network),
        join_network_command()
    )
}

/// The text that takes the place of a network's standing file, made only once that file is found to be of the writer's secret and owner.
pub struct OwnNetworkText(String);

impl OwnNetworkText {
    /// The text as the file holds it.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What a network's standing file is locked, read and written over with, supplied by the composition root.
pub trait StandingNetworkFiles: FileTextReader {
    /// What keeps the other writers of a network's file out while it is held.
    type Lock;

    /// The clock a writer stands by on for a network's file that another holds.
    fn lock_clock(&self) -> &dyn BlockingClock;

    /// Takes the lock of the network's file that stands at the path, none where another holds it.
    ///
    /// # Errors
    ///
    /// Fails with `NotFound` where no file stands, or with the operating system's error.
    fn try_lock_network_file(&self, config_file: &Path) -> io::Result<Option<Self::Lock>>;

    /// Writes the replacement whole over the locked network's file, readable by its owner alone, and says false, nothing written, where the locked file no longer stands at the path.
    ///
    /// # Errors
    ///
    /// Fails with the operating system's error when the file cannot be written or renamed, naming the temporary file when its removal fails too.
    fn replace_file(
        &self,
        path: &Path,
        replacement: &OwnNetworkText,
        locked: &Self::Lock,
    ) -> io::Result<bool>;
}

impl StandingNetworkFiles for OperatingSystemFilesystem {
    type Lock = File;

    fn lock_clock(&self) -> &dyn BlockingClock {
        &ThreadClock
    }

    /// Locks the file itself.
    fn try_lock_network_file(&self, config_file: &Path) -> io::Result<Option<File>> {
        try_lock_standing_file(config_file)
    }

    /// Replaces the file atomically through a temporary file beside it, looking right before the rename whether the locked file is still the one at the path.
    fn replace_file(
        &self,
        path: &Path,
        replacement: &OwnNetworkText,
        locked: &File,
    ) -> io::Result<bool> {
        write_atomically_where(path, replacement.as_str(), || stands_at(locked, path))
    }
}

/// Whose a network's file is: the network's secret and owner.
#[derive(Clone, PartialEq, Eq)]
pub struct NetworkIdentity {
    secret: String,
    owner: String,
}

impl NetworkIdentity {
    /// Whose file the network of this configuration keeps.
    pub fn of(config: &NetworkConfig) -> Self {
        Self {
            secret: config.secret.clone(),
            owner: config.owner.clone(),
        }
    }

    /// Replaces, while the lock on the networks' directory is held, the standing file of this network by one with the hosts that `change` makes of it but for the removed ones, none leaving it as it stands, in one step to every other writer of the file, the list of the removed ones right before it where that changed, standing by for them no longer than `wait` in all, and returns what the file then holds.
    ///
    /// # Errors
    /// Returns the `NetworkFileError` of `change`, and one when the file is malformed, gone, held by another or of another network, or when it or the list cannot be locked, read or written; both then stand as they stood.
    pub fn replace_standing_file(
        &self,
        _alone: &LockedDirectory,
        files: &impl NetworkFilesystem,
        path: &Path,
        wait: Duration,
        removed: &RemovedHosts,
        change: impl Fn(&NetworkConfig) -> Result<Option<Vec<Host>>, NetworkFileError>,
    ) -> Result<NetworkConfig, NetworkFileError> {
        let clock = files.lock_clock();
        let began = clock.now();
        let until = began.checked_add(wait).unwrap_or(began);
        loop {
            let locked = files
                .try_lock_network_file(path)
                .map_err(standing_file_error(path, write_error(path)))?;
            if let Some(lock) = locked {
                let standing = self.own_standing_file(path, files)?;
                let Some(hosts) = change(&standing)? else {
                    return Ok(standing);
                };
                let replacing = removed.left_out_of(&NetworkConfig { hosts, ..standing });
                let replacement = OwnNetworkText(replacing.validated_text(path)?);
                let is_replaced = removed.written_before(files, || {
                    files
                        .replace_file(path, &replacement, &lock)
                        .map_err(write_error(path))
                })?;
                if is_replaced {
                    return Ok(replacing);
                }
            }
            if clock.now() >= until {
                return Err(NetworkFileError::FileHeld {
                    path: path.to_owned(),
                });
            }
            clock.pause(LOCK_RETRY_PAUSE);
        }
    }

    /// The configuration the standing file holds, refusing a file that is gone or of another network.
    fn own_standing_file(
        &self,
        path: &Path,
        files: &impl StandingNetworkFiles,
    ) -> Result<NetworkConfig, NetworkFileError> {
        let text = files
            .read_text(path)
            .map_err(standing_file_error(path, |source| NetworkFileError::Read {
                path: path.to_owned(),
                source,
            }))?;
        let standing = network_in_text(path, &text)?;
        if *self == Self::of(&standing) {
            Ok(standing)
        } else {
            Err(NetworkFileError::FileOfAnotherNetwork {
                path: path.to_owned(),
            })
        }
    }
}

/// Why the file at the path was not read: a link that leads to nothing has its name, or what the system says.
pub fn why_unread(
    path: &Path,
    source: io::Error,
    filesystem: &(impl FileTextReader + ?Sized),
) -> NetworkFileError {
    LinkToNothing::at(path, filesystem).map_or_else(
        || NetworkFileError::Read {
            path: path.to_owned(),
            source,
        },
        NetworkFileError::LinkedToNothing,
    )
}

/// Wraps a write failure of the file at the path.
fn write_error(path: &Path) -> impl FnOnce(io::Error) -> NetworkFileError {
    |source| NetworkFileError::Write {
        path: path.to_owned(),
        source,
    }
}

/// Wraps a failure to reach the standing file at the path, a missing one being told as gone.
fn standing_file_error(
    path: &Path,
    otherwise: impl FnOnce(io::Error) -> NetworkFileError,
) -> impl FnOnce(io::Error) -> NetworkFileError {
    |source| match source.kind() {
        io::ErrorKind::NotFound => NetworkFileError::FileGone {
            path: path.to_owned(),
        },
        _ => otherwise(source),
    }
}

/// Locks the file at the path until the returned file is dropped, none where another holds it.
fn try_lock_standing_file(path: &Path) -> io::Result<Option<File>> {
    let file = open_to_lock(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(failure)) => Err(failure),
    }
}

/// Opens a network's file for its lock, with the write access that a network file system asks of an exclusive lock wherever the file's mode gives it.
fn open_to_lock(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .or_else(|refusal| {
            if refusal.kind() == io::ErrorKind::PermissionDenied {
                File::open(path)
            } else {
                Err(refusal)
            }
        })
}

/// Whether the opened file is still the one at the path, by device and inode.
fn stands_at(file: &File, path: &Path) -> io::Result<bool> {
    let opened = file.metadata()?;
    match fs::metadata(path) {
        Ok(standing) => Ok((opened.dev(), opened.ino()) == (standing.dev(), standing.ino())),
        Err(failure) if failure.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(failure) => Err(failure),
    }
}

/// Adds the host, stamping it later than every record held of its id when it replaces that host's relay, so that no older copy wins a merge.
pub fn record_host(
    network: &mut NetworkConfig,
    mut added: Host,
    UnixSeconds(now): UnixSeconds,
) -> RelayChange {
    let named: Vec<&Host> = network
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
            .chain([now])
            .max();
        RelayChange::Replaced
    } else {
        RelayChange::NotReplaced
    };
    network.hosts.push(added);
    change
}

/// A refusal to read or to rewrite a network's file.
#[derive(Debug)]
pub enum NetworkFileError {
    /// What the file or the configuration to be written holds is no network's.
    Text(ConfigError),
    /// The name of the file is that of a link whose file is not there.
    LinkedToNothing(LinkToNothing),
    /// The text holds a key by its form and none by its bytes.
    KeyOfNoUse {
        path: PathBuf,
        key: StoredKey,
        source: KeyError,
    },
    /// A line of the list of the hosts taken out names none.
    NoHostOnALineOfTheRemoved {
        path: PathBuf,
        line: usize,
    },
    /// The hosts taken out leave the network none.
    NoHostLeft {
        network: Handle,
        list: PathBuf,
    },
    /// The list of the hosts taken out holds a change that the network's file does not.
    ListNotPutBack {
        /// Why the network's file was not written, none where it was replaced or moved away meanwhile.
        unwritten: Option<Box<Self>>,
        list: PathBuf,
        source: io::Error,
    },
    Read {
        path: PathBuf,
        source: io::Error,
    },
    Write {
        path: PathBuf,
        source: io::Error,
    },
    /// A directory on the way to the file is closed, so that nobody can tell whether the file stands.
    OutOfReach {
        path: PathBuf,
        closed: PathBuf,
        source: io::Error,
    },
    FileGone {
        path: PathBuf,
    },
    FileOfAnotherNetwork {
        path: PathBuf,
    },
    FileHeld {
        path: PathBuf,
    },
}

/// A key that the text of a network's file holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoredKey {
    Secret,
    Owner,
    HostId,
}

impl StoredKey {
    /// The name of the field that holds it.
    const fn field(self) -> &'static str {
        match self {
            Self::Secret => SECRET_FIELD,
            Self::Owner => OWNER_FIELD,
            Self::HostId => HOST_ID_FIELD,
        }
    }

    /// What a person does where the text holds none, as it stands after the cause, and nothing where the cause says enough.
    const fn act(self) -> &'static str {
        match self {
            Self::Owner => {
                "; take the owner's line from a backup or join the network again by its invitation"
            }
            Self::Secret | Self::HostId => "",
        }
    }
}

impl From<ConfigError> for NetworkFileError {
    fn from(refusal: ConfigError) -> Self {
        Self::Text(refusal)
    }
}

impl NetworkFileError {
    /// Whether no file of this network stands at the path: the file there is gone or of another network.
    pub const fn finds_no_own_file(&self) -> bool {
        match self {
            Self::FileGone { .. }
            | Self::LinkedToNothing(_)
            | Self::FileOfAnotherNetwork { .. } => true,
            Self::Read { .. }
            | Self::Write { .. }
            | Self::OutOfReach { .. }
            | Self::FileHeld { .. }
            | Self::KeyOfNoUse { .. }
            | Self::NoHostOnALineOfTheRemoved { .. }
            | Self::NoHostLeft { .. }
            | Self::ListNotPutBack { .. }
            | Self::Text(_) => false,
        }
    }
}

impl fmt::Display for NetworkFileError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(refusal) => write!(formatter, "{refusal}"),
            Self::LinkedToNothing(link) => write!(formatter, "{link}"),
            Self::KeyOfNoUse { path, key, source } => write!(
                formatter,
                "{}: the configuration's {} is not usable: {source}{}",
                path.display(),
                key.field(),
                key.act()
            ),
            Self::NoHostOnALineOfTheRemoved { path, line } => write!(
                formatter,
                "{}: line {line} names no host that was taken out: a line holds a host's id, a space and its domain. Mend that line, or move the file to another place, after which each host in it can come back by its own word",
                path.display()
            ),
            Self::NoHostLeft { network, list } => write!(
                formatter,
                "without the hosts that were taken out here, network {} has none left, so nothing was written. Add another with `{}` or, where {} is gone, join by an invitation that names another; then start this session again. To reach one that was taken out again, move {} to another place",
                network.as_str(),
                add_host_command(network),
                network_config_file_name(network),
                list.display()
            ),
            Self::ListNotPutBack {
                unwritten,
                list,
                source,
            } => {
                match unwritten {
                    Some(refusal) => write!(formatter, "{refusal}")?,
                    None => formatter.write_str(REPLACED_OR_MOVED_AWAY)?,
                }
                write!(
                    formatter,
                    "; and {}, which has the change already, could not be put back as it stood: {source}. Run this again",
                    list.display()
                )
            }
            Self::Read { path, source } if source.kind() == io::ErrorKind::NotFound => {
                write_no_network_here(
                    formatter,
                    &path.file_stem().unwrap_or_default().to_string_lossy(),
                )
            }
            Self::Read {
                path: withheld,
                source,
            }
            | Self::Write {
                path: withheld,
                source,
            }
            | Self::OutOfReach {
                closed: withheld,
                source,
                ..
            } => write!(formatter, "{}: {source}", withheld.display()),
            Self::FileGone { path } => write!(formatter, "{}: the file is gone", path.display()),
            Self::FileOfAnotherNetwork { path } => write!(
                formatter,
                "{}: the file is of another network now",
                path.display()
            ),
            Self::FileHeld { path } => {
                write!(formatter, "{}: {HELD_BY_ANOTHER}", path.display())
            }
        }
    }
}

impl NetworkFileError {
    /// The refusal as the program tells it, with what a person does to end it where the file or a directory on the way to it is closed.
    #[must_use]
    pub fn with_its_act(&self, filesystem: &impl FileTextReader) -> String {
        match self {
            Self::Read { path, source } => told_with_its_act(self, path, source, filesystem),
            Self::Write { path, source } | Self::OutOfReach { path, source, .. } => {
                let directory = path.parent().unwrap_or(path);
                told_with_its_act(self, directory, source, filesystem)
            }
            Self::FileGone { .. }
            | Self::LinkedToNothing(_)
            | Self::FileOfAnotherNetwork { .. }
            | Self::FileHeld { .. }
            | Self::KeyOfNoUse { .. }
            | Self::NoHostOnALineOfTheRemoved { .. }
            | Self::NoHostLeft { .. }
            | Self::ListNotPutBack { .. }
            | Self::Text(_) => self.to_string(),
        }
    }
}

/// The network of the file at the path.
///
/// # Errors
/// Returns a `NetworkFileError` when the file cannot be read or its text is that of no network.
pub fn network_read(
    path: &Path,
    filesystem: &(impl FileTextReader + ?Sized),
) -> Result<NetworkConfig, NetworkFileError> {
    let text = filesystem
        .read_text(path)
        .map_err(|source| why_unread(path, source, filesystem))?;
    network_in_text(path, &text)
}

/// The network of the text of its file, which is judged here alone.
///
/// # Errors
/// Returns a `NetworkFileError` when the text is not a valid network configuration, or its owner or a host's id is no key.
pub fn network_in_text(path: &Path, text: &str) -> Result<NetworkConfig, NetworkFileError> {
    let config = NetworkConfig::of_text(path, text)?;
    require_keys_are_keys(path, &config)?;
    Ok(config)
}

/// Refuses the network of the text at the path whose owner or one of whose hosts is no key, which no session can join.
///
/// # Errors
/// Returns `KeyOfNoUse` for the first such key.
pub fn require_keys_are_keys(path: &Path, config: &NetworkConfig) -> Result<(), NetworkFileError> {
    parse_public_key(&config.owner).map_err(key_of_no_use(path, StoredKey::Owner))?;
    config.hosts.iter().try_for_each(|host| {
        public_key_of_host(host)
            .map(drop)
            .map_err(key_of_no_use(path, StoredKey::HostId))
    })
}

/// The host's id as the key that it is.
///
/// # Errors
/// Returns `NotAnEd25519PublicKey` for an id that is none.
pub fn public_key_of_host(host: &Host) -> Result<PublicKey, KeyError> {
    public_key_of(&host.id).ok_or(KeyError::NotAnEd25519PublicKey)
}

/// Turns a key error into the refusal that names the text at the path and the key in it.
pub fn key_of_no_use(path: &Path, key: StoredKey) -> impl FnOnce(KeyError) -> NetworkFileError {
    move |source| NetworkFileError::KeyOfNoUse {
        path: path.to_owned(),
        key,
        source,
    }
}

/// Merges, while the lock on the networks' directory is held, the configuration into the standing file of its secret and owner, standing by no longer than `wait` for other writers, drops the removed hosts and the expired learned ones, writes the result whole, and returns it.
///
/// # Errors
/// Returns a `NetworkFileError` when the configuration or the file is malformed, the removed hosts leave none, the file is gone, held by another or of another network, or it cannot be locked, read or written.
pub fn rewrite(
    config: &NetworkConfig,
    removed: &RemovedHosts,
    alone: &LockedDirectory,
    files: &impl NetworkFilesystem,
    path: &Path,
    now: UnixSeconds,
    wait: Duration,
) -> Result<NetworkConfig, NetworkFileError> {
    config.validate(path)?;
    NetworkIdentity::of(config).replace_standing_file(
        alone,
        files,
        path,
        wait,
        removed,
        |standing| hosts_merged_into(standing, config, removed, now).map(Some),
    )
}

#[cfg(test)]
#[path = "../../../core/tests/common/clock_moved_by_pauses.rs"]
pub mod clock_moved_by_pauses;

/// A lock that every writer of a test holds beside the others, for what the lock on the file alone does.
#[cfg(test)]
pub fn shared_lock() -> LockedDirectory {
    let shared = crate::free_directory::Locking {
        open: |directory| File::open(directory),
        lock: File::lock_shared,
    };
    LockedDirectory::if_it_stands(&std::env::temp_dir(), shared)
        .unwrap_or_else(|refusal| panic!("{refusal}"))
        .unwrap()
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeSet;
    use std::fs::Permissions;
    use std::num::NonZeroU64;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Instant;

    use estafette::config::UnixMillis;
    use estafette::crypto::KEY_LEN;
    use estafette::keys::HEX_CHARS_PER_KEY;
    use estafette::wire;
    use estafette_private_entry::{OWNER_ONLY_FILE_MODE, PERMISSION_BITS_MASK, write_atomically};
    use iroh::SecretKey;

    use super::clock_moved_by_pauses::{ClockMovedByPauses, SPEC_COMMAND_WAIT};
    use super::*;
    use crate::rerun_under_umask;
    use crate::scratch_directory::{self, ScratchDirectory};

    fn scratch_directory(test_name: &str) -> ScratchDirectory {
        scratch_directory::scratch_directory("network-file", test_name)
    }

    /// What the tests do with a network whose file they lay down themselves.
    trait LaidDown {
        /// Writes this network as the file at the path, over whatever stands there.
        fn write_over(&self, path: &Path);

        /// Whose file this network's is.
        fn identity(&self) -> NetworkIdentity;
    }

    impl LaidDown for NetworkConfig {
        fn write_over(&self, path: &Path) {
            write_atomically(path, &self.validated_text(path).unwrap()).unwrap();
        }

        fn identity(&self) -> NetworkIdentity {
            NetworkIdentity::of(self)
        }
    }

    /// The network of the file.
    fn load(path: &Path) -> Result<NetworkConfig, NetworkFileError> {
        network_read(path, &files())
    }

    /// Rewrites the file as a writer does that holds the shared lock.
    fn rewrite(
        config: &NetworkConfig,
        files: &impl NetworkFilesystem,
        path: &Path,
        now: u64,
        wait: Duration,
    ) -> Result<NetworkConfig, NetworkFileError> {
        super::rewrite(
            config,
            &RemovedHosts::none(),
            &shared_lock(),
            files,
            path,
            UnixSeconds(now),
            wait,
        )
    }

    const NOW_SECONDS: u64 = 1_800_000_000;

    const NOW_MILLIS: UnixMillis = UnixMillis(NOW_SECONDS * MILLIS_PER_SECOND);

    const GROUP_READABLE_FILE_MODE: u32 = 0o644;

    const CONCURRENT_WRITERS: usize = 8;

    const CONCURRENT_ROUNDS: usize = 50;

    const OWNER_READ_ONLY_FILE_MODE: u32 = 0o400;

    /// How long a test's writers at once may wait for their turn before the test says so.
    const WRITERS_AT_ONCE_WAIT: Duration = Duration::from_secs(60);

    /// How long a writer waits that tries once and again at its next save.
    const NO_WAIT: Duration = Duration::ZERO;

    /// A wait short enough for a test to see it end, for a file that is replaced at every look.
    const SHORT_WAIT: Duration = Duration::from_millis(50);

    /// More looks than any save makes within the short wait, each replacing the file on disk.
    const LOOKS_NO_SHORT_WAIT_HOLDS: u32 = 100_000;

    const SAVERS_AT_ONCE: usize = 2;

    const SAVE_ROUNDS: usize = 100;

    fn files() -> OperatingSystemFilesystem {
        OperatingSystemFilesystem::of_this_process().unwrap()
    }

    /// The lock of the file at the path, as another program holds it until the returned file is dropped.
    pub fn held_by_another_program(path: &Path) -> File {
        let file = File::open(path).unwrap();
        file.lock().unwrap();
        file
    }

    /// The operating system's files, standing by on the clock given.
    struct FilesOnClock<'a>(&'a ClockMovedByPauses<'a>);

    impl FileTextReader for FilesOnClock<'_> {
        fn read_text(&self, path: &Path) -> io::Result<String> {
            files().read_text(path)
        }

        fn path_exists(&self, path: &Path) -> io::Result<bool> {
            files().path_exists(path)
        }

        fn is_a_link(&self, path: &Path) -> bool {
            files().is_a_link(path)
        }
    }

    impl StandingNetworkFiles for FilesOnClock<'_> {
        type Lock = File;

        fn lock_clock(&self) -> &dyn BlockingClock {
            self.0
        }

        fn try_lock_network_file(&self, config_file: &Path) -> io::Result<Option<File>> {
            try_lock_standing_file(config_file)
        }

        fn replace_file(
            &self,
            path: &Path,
            replacement: &OwnNetworkText,
            locked: &File,
        ) -> io::Result<bool> {
            files().replace_file(path, replacement, locked)
        }
    }

    impl NetworkFilesystem for FilesOnClock<'_> {
        fn create_new_owner_only_file(&self, path: &Path, contents: &str) -> io::Result<()> {
            files().create_new_owner_only_file(path, contents)
        }

        fn replace_owner_only_file(&self, path: &Path, contents: &str) -> io::Result<()> {
            files().replace_owner_only_file(path, contents)
        }

        fn remove_file(&self, path: &Path) -> io::Result<()> {
            files().remove_file(path)
        }
    }

    fn hex_key(digit: char) -> String {
        digit.to_string().repeat(HEX_CHARS_PER_KEY)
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
            .write_over(&path);
            let held = network(vec![learned(
                host_key(b'a'),
                HELD_RELAY,
                held_ts,
                NOW_MILLIS,
            )]);

            let merged = rewrite(&held, &files(), &path, NOW_SECONDS, COMMAND_LOCK_WAIT).unwrap();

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
        on_disk.write_over(&path);
        let held = network(vec![
            learned(host_key(b'a'), "https://a/", Some(9), heard_before(50)),
            learned(host_key(b'b'), "https://b/", Some(4), heard_before(5)),
            learned(host_key(b'd'), "https://m/", Some(3), heard_before(30)),
        ]);

        let merged = rewrite(&held, &files(), &path, NOW_SECONDS, COMMAND_LOCK_WAIT).unwrap();

        let mut expected_hosts = vec![
            learned(host_key(b'a'), "https://a/", Some(9), heard_before(10)),
            learned(host_key(b'b'), "https://b/", Some(8), heard_before(5)),
            learned(host_key(b'c'), "https://c/", Some(7), heard_before(20)),
            learned(host_key(b'd'), "https://m/", Some(3), heard_before(30)),
        ];
        expected_hosts.sort_by_key(|host| host.id);
        let expected = network(expected_hosts);
        assert_eq!(merged, expected);
        assert_eq!(load(&path).unwrap(), expected);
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

        network(Vec::new()).write_over(&path);

        let written = rewrite(&held, &files(), &path, NOW_SECONDS, COMMAND_LOCK_WAIT).unwrap();

        let ids: BTreeSet<wire::WirePublicKey> = written.hosts.iter().map(|host| host.id).collect();
        assert_eq!(ids, BTreeSet::from([host_key(b'2'), host_key(b'3')]));
        assert_eq!(load(&path).unwrap(), written);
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
            network(vec![on_disk.clone()]).write_over(&path);

            let merged = rewrite(
                &network(vec![held.clone()]),
                &files(),
                &path,
                NOW_SECONDS,
                COMMAND_LOCK_WAIT,
            )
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
        held.write_over(&path);
        fs::set_permissions(&path, Permissions::from_mode(GROUP_READABLE_FILE_MODE)).unwrap();

        rewrite(&held, &files(), &path, NOW_SECONDS, COMMAND_LOCK_WAIT).unwrap();

        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & PERMISSION_BITS_MASK, OWNER_ONLY_FILE_MODE);
    }

    /// Spec 3.3: the file is 0600 after a rewrite whatever the umask, also when the umask clears the owner's read bit.
    #[test]
    fn rewrite_leaves_the_file_owner_only_under_a_umask_that_clears_the_owners_read_bit() {
        if let Some(directory) = rerun_under_umask::directory_handed_by_parent() {
            let path = directory.join("net.toml");
            let held = network(vec![learned(
                host_key(b'a'),
                "https://a/",
                Some(1),
                NOW_MILLIS,
            )]);
            held.write_over(&path);
            rewrite(&held, &files(), &path, NOW_SECONDS, COMMAND_LOCK_WAIT).unwrap();
            return;
        }
        let directory = scratch_directory("mode-under-umask");

        rerun_under_umask::rerun_under_umask(
            rewrite_leaves_the_file_owner_only_under_a_umask_that_clears_the_owners_read_bit,
            rerun_under_umask::OWNER_READ_CLEARING_UMASK,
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
        let held = network(vec![learned(
            host_key(b'a'),
            "https://a/",
            Some(1),
            NOW_MILLIS,
        )]);
        held.write_over(&path);

        rewrite(&held, &files(), &path, NOW_SECONDS, COMMAND_LOCK_WAIT).unwrap();

        let names: Vec<_> = fs::read_dir(&directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["net.toml"]);
    }

    /// Spec 3.3: a rewrite over a malformed file refuses and leaves the file as it was.
    #[test]
    fn rewrite_refuses_a_malformed_file_and_leaves_it_untouched() {
        let directory = scratch_directory("malformed");
        let path = directory.join("net.toml");
        fs::write(&path, "secret = ").unwrap();

        let outcome = rewrite(
            &network(vec![]),
            &files(),
            &path,
            NOW_SECONDS,
            COMMAND_LOCK_WAIT,
        );

        assert!(matches!(
            outcome,
            Err(NetworkFileError::Text(ConfigError::Malformed { .. }))
        ));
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
        held.write_over(&path);

        for _round in 0..CONCURRENT_ROUNDS {
            std::thread::scope(|scope| {
                let mut writers = Vec::new();
                for _writer in 0..CONCURRENT_WRITERS {
                    writers.push(scope.spawn(|| {
                        rewrite(&held, &files(), &path, NOW_SECONDS, WRITERS_AT_ONCE_WAIT)
                    }));
                }
                for writer in writers {
                    let written = writer
                        .join()
                        .unwrap()
                        .expect("a writer had its turn within 60 s");
                    assert_eq!(written, held);
                }
            });
        }
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 1);
    }

    /// Saves as a session does, trying once and again at a next save, until the file takes it.
    fn save_as_sessions_do(saver: &NetworkConfig, path: &Path) {
        let began = Instant::now();
        loop {
            match rewrite(saver, &files(), path, NOW_SECONDS, NO_WAIT) {
                Ok(_saved) => return,
                Err(NetworkFileError::FileHeld { .. })
                    if began.elapsed() < WRITERS_AT_ONCE_WAIT =>
                {
                    std::thread::yield_now();
                }
                Err(refusal) => panic!("no save within 60 s: {refusal}"),
            }
        }
    }

    /// Spec 3.3: of two savers at once, each host that either learned stands in the file afterwards.
    #[test]
    fn spec_3_3_two_savers_at_once_keep_every_host_that_either_learned() {
        let directory = scratch_directory("concurrent-hosts");
        let path = directory.join("net.toml");
        let savers: Vec<NetworkConfig> = (1..)
            .take(SAVERS_AT_ONCE)
            .map(|seed| {
                network(vec![learned(
                    host_key(seed),
                    "https://a/",
                    Some(1),
                    NOW_MILLIS,
                )])
            })
            .collect();

        for round in 0..SAVE_ROUNDS {
            network(Vec::new()).write_over(&path);
            std::thread::scope(|scope| {
                for saver in &savers {
                    scope.spawn(|| save_as_sessions_do(saver, &path));
                }
            });

            let kept = load(&path).unwrap().hosts.len();

            assert_eq!(kept, SAVERS_AT_ONCE, "round {round}");
        }
    }

    /// Spec 3.3: a rewrite refuses a held configuration of the wrong shape before writing anything.
    #[test]
    fn rewrite_refuses_a_held_configuration_of_the_wrong_shape() {
        let directory = scratch_directory("held-shape");
        let path = directory.join("net.toml");
        let mut held = network(vec![]);
        held.secret = "short".to_owned();

        let outcome = rewrite(&held, &files(), &path, NOW_SECONDS, COMMAND_LOCK_WAIT);

        assert!(matches!(
            outcome,
            Err(NetworkFileError::Text(ConfigError::InvalidField { .. }))
        ));
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 0);
    }

    /// Spec 3.3: a network's file of another secret or owner is another network's, which a rewrite neither merges into nor replaces.
    #[test]
    fn spec_3_3_a_rewrite_leaves_a_file_of_another_secret_or_owner_as_it_stands() {
        let directory = scratch_directory("another-network");
        let held = network(vec![learned(
            host_key(b'a'),
            "https://a/",
            Some(1),
            NOW_MILLIS,
        )]);
        let others = [
            ("secret", hex_key('7'), held.owner.clone()),
            ("owner", held.secret.clone(), hex_key('7')),
            ("both", hex_key('8'), hex_key('7')),
        ];
        for (differing, secret, owner) in others {
            let path = directory.join(format!("{differing}.toml"));
            NetworkConfig {
                secret,
                owner,
                hosts: Vec::new(),
            }
            .write_over(&path);
            let standing = fs::read(&path).unwrap();

            let refusal =
                rewrite(&held, &files(), &path, NOW_SECONDS, COMMAND_LOCK_WAIT).unwrap_err();

            assert_eq!(
                refusal.to_string(),
                format!("{}: the file is of another network now", path.display()),
                "{differing}"
            );
            assert!(fs::read(&path).unwrap() == standing, "{differing}");
        }
    }

    /// Spec 3.3: a rewrite makes no network's file: one that was moved away, alone or with its directory, is told as gone.
    #[test]
    fn spec_3_3_a_rewrite_makes_no_file_where_none_stands() {
        let directory = scratch_directory("missing");

        for path in [
            directory.join("net.toml"),
            directory.join("absent-directory").join("net.toml"),
        ] {
            let refusal = rewrite(
                &network(Vec::new()),
                &files(),
                &path,
                NOW_SECONDS,
                COMMAND_LOCK_WAIT,
            )
            .unwrap_err();

            assert_eq!(
                refusal.to_string(),
                format!("{}: the file is gone", path.display())
            );
            assert!(!path.exists(), "{}", path.display());
        }
    }

    /// Spec 3.3: a file that its owner may only read is rewritten all the same, since a rewrite replaces it.
    #[test]
    fn spec_3_3_a_rewrite_replaces_a_file_that_its_owner_may_only_read() {
        let directory = scratch_directory("read-only-file");
        let path = directory.join("net.toml");
        network(Vec::new()).write_over(&path);
        fs::set_permissions(&path, Permissions::from_mode(OWNER_READ_ONLY_FILE_MODE)).unwrap();
        let held = network(vec![learned(
            host_key(b'a'),
            "https://a/",
            Some(1),
            NOW_MILLIS,
        )]);

        rewrite(&held, &files(), &path, NOW_SECONDS, COMMAND_LOCK_WAIT).unwrap();

        assert_eq!(load(&path).unwrap(), held);
    }

    /// The held network in a scratch directory of the test's own, its file written.
    fn written_network_file(test_name: &str) -> (ScratchDirectory, PathBuf) {
        let directory = scratch_directory(test_name);
        let path = directory.join("net.toml");
        network(Vec::new()).write_over(&path);
        (directory, path)
    }

    /// The network of another secret than the held one.
    fn another_network() -> NetworkConfig {
        NetworkConfig {
            secret: hex_key('7'),
            ..network(Vec::new())
        }
    }

    /// A network that has learned one host.
    fn network_that_learned(seed: u8) -> NetworkConfig {
        network(vec![learned(
            host_key(seed),
            "https://a/",
            Some(1),
            NOW_MILLIS,
        )])
    }

    /// The change that adds the learned host, after the test has had the file replaced between the look and the rename.
    fn adding_after(
        replace: impl Fn(),
        adds: NetworkConfig,
    ) -> impl Fn(&NetworkConfig) -> Result<Option<Vec<Host>>, NetworkFileError> {
        move |standing| {
            replace();
            hosts_merged_into(
                standing,
                &adds,
                &RemovedHosts::none(),
                UnixSeconds(NOW_SECONDS),
            )
            .map(Some)
        }
    }

    /// Spec 3.3: a command waits 1000 milliseconds in all for a file that another program holds, and no longer.
    #[test]
    fn spec_3_3_a_command_gives_up_a_file_that_another_program_holds_after_1000_ms() {
        let (_directory, path) = written_network_file("held");
        let _holder = held_by_another_program(&path);
        let clock = ClockMovedByPauses::doing(&|| {});

        let refusal = rewrite(
            &network(Vec::new()),
            &FilesOnClock(&clock),
            &path,
            NOW_SECONDS,
            COMMAND_LOCK_WAIT,
        )
        .unwrap_err();

        assert_eq!(
            refusal.to_string(),
            format!("{}: another program holds the file", path.display())
        );
        assert_eq!(clock.paused.get(), SPEC_COMMAND_WAIT);
    }

    /// Spec 3.3: a session tries a file that another program holds once, and waits for it not at all.
    #[test]
    fn spec_3_3_a_session_tries_a_held_file_once_and_never_waits() {
        let (_directory, path) = written_network_file("held-from-a-session");
        let _holder = held_by_another_program(&path);
        let clock = ClockMovedByPauses::doing(&|| panic!("a session waited"));

        let refusal = rewrite(
            &network(Vec::new()),
            &FilesOnClock(&clock),
            &path,
            NOW_SECONDS,
            NO_WAIT,
        )
        .unwrap_err();

        assert!(
            matches!(refusal, NetworkFileError::FileHeld { .. }),
            "{}",
            refusal
        );
    }

    /// Spec 3.3: a file replaced and held anew during a command's wait is given up after 1000 milliseconds in all, the beginnings anew included.
    #[test]
    fn spec_3_3_a_file_replaced_and_held_anew_during_a_commands_wait_is_given_up_after_1000_ms_in_all()
     {
        let (_directory, path) = written_network_file("replaced-and-held-anew");
        let holder = RefCell::new(held_by_another_program(&path));
        let replaces_and_holds_anew = || {
            network(Vec::new()).write_over(&path);
            holder.replace(held_by_another_program(&path));
        };
        let clock = ClockMovedByPauses::doing(&replaces_and_holds_anew);

        let refusal = rewrite(
            &network(Vec::new()),
            &FilesOnClock(&clock),
            &path,
            NOW_SECONDS,
            COMMAND_LOCK_WAIT,
        )
        .unwrap_err();

        assert!(
            matches!(refusal, NetworkFileError::FileHeld { .. }),
            "{}",
            refusal
        );
        assert_eq!(clock.paused.get(), SPEC_COMMAND_WAIT);
    }

    /// Spec 3.3: a writer that waited for another writes the file that took the place of the one that was held.
    #[test]
    fn spec_3_3_a_writer_that_waited_writes_the_file_that_took_the_place_of_the_one_held() {
        let (_directory, path) = written_network_file("replaced-while-waiting");
        let holder = RefCell::new(Some(held_by_another_program(&path)));
        let replaces_and_lets_go = || {
            if let Some(held) = holder.take() {
                network_that_learned(b'b').write_over(&path);
                drop(held);
            }
        };
        let clock = ClockMovedByPauses::doing(&replaces_and_lets_go);

        let written = rewrite(
            &network_that_learned(b'a'),
            &FilesOnClock(&clock),
            &path,
            NOW_SECONDS,
            COMMAND_LOCK_WAIT,
        )
        .unwrap();

        assert_eq!(written.hosts.len(), 2);
        assert_eq!(load(&path).unwrap(), written);
    }

    /// Spec 3.3: another network's file that takes the path between the look and the rename is left as it is.
    #[test]
    fn spec_3_3_another_networks_file_that_arrives_before_the_rename_is_left_as_it_is() {
        let (_directory, path) = written_network_file("another-before-the-rename");
        let replace = || another_network().write_over(&path);

        let refusal = network(Vec::new())
            .identity()
            .replace_standing_file(
                &shared_lock(),
                &files(),
                &path,
                COMMAND_LOCK_WAIT,
                &RemovedHosts::none(),
                adding_after(replace, network_that_learned(b'a')),
            )
            .unwrap_err();

        assert!(
            matches!(refusal, NetworkFileError::FileOfAnotherNetwork { .. }),
            "{}",
            refusal
        );
        assert_eq!(load(&path).unwrap(), another_network());
    }

    /// Spec 3.3: a save whose file was replaced between the look and the rename begins anew on the file that stands.
    #[test]
    fn spec_3_3_a_save_whose_file_was_replaced_before_the_rename_begins_anew_on_the_new_one() {
        let (_directory, path) = written_network_file("replaced-before-the-rename");
        let is_replaced = Cell::new(false);
        let replace_once = || {
            if !is_replaced.replace(true) {
                network_that_learned(b'b').write_over(&path);
            }
        };

        let written = network(Vec::new())
            .identity()
            .replace_standing_file(
                &shared_lock(),
                &files(),
                &path,
                COMMAND_LOCK_WAIT,
                &RemovedHosts::none(),
                adding_after(replace_once, network_that_learned(b'a')),
            )
            .unwrap();

        assert_eq!(written.hosts.len(), 2);
        assert_eq!(load(&path).unwrap(), written);
    }

    /// Spec 3.3: a save that finds its file replaced at every look fails as a held one does once its wait is over, a session's at once.
    #[test]
    fn spec_3_3_a_file_replaced_at_every_look_is_given_up_as_a_held_one() {
        let (_directory, path) = written_network_file("replaced-at-every-look");

        for wait in [NO_WAIT, SHORT_WAIT] {
            let looks = Cell::new(0_u32);
            let replace = || {
                looks.set(looks.get().saturating_add(1));
                assert!(
                    looks.get() < LOOKS_NO_SHORT_WAIT_HOLDS,
                    "the save never gave up"
                );
                network(Vec::new()).write_over(&path);
            };

            let refusal = network(Vec::new())
                .identity()
                .replace_standing_file(
                    &shared_lock(),
                    &files(),
                    &path,
                    wait,
                    &RemovedHosts::none(),
                    adding_after(replace, network_that_learned(b'a')),
                )
                .unwrap_err();

            assert!(
                matches!(refusal, NetworkFileError::FileHeld { .. }),
                "{}",
                refusal
            );
            assert!(wait != NO_WAIT || looks.get() == 1, "{wait:?}");
            assert_eq!(load(&path).unwrap(), network(Vec::new()));
        }
    }

    /// Spec 3.3: a refusal to read and a refusal to write each carry the file system's own error as their source.
    #[test]
    fn a_failed_read_and_a_failed_write_each_keep_the_file_systems_error() {
        let directory = scratch_directory("io-chain");
        let unreadable = directory.join("absent.toml");
        let unwritable = directory.join("net.toml");
        fs::create_dir(&unwritable).unwrap();

        let read_refusal = load(&unreadable).unwrap_err();
        let write_refusal = rewrite(
            &network(Vec::new()),
            &files(),
            &unwritable,
            NOW_SECONDS,
            COMMAND_LOCK_WAIT,
        )
        .unwrap_err();

        assert!(
            matches!(&read_refusal, NetworkFileError::Read { source, .. } if source.kind() == io::ErrorKind::NotFound)
        );
        assert!(
            matches!(&write_refusal, NetworkFileError::Write { source, .. } if source.kind() == io::ErrorKind::IsADirectory)
        );
    }
}
