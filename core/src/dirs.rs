use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::clock::ThreadClock;
use crate::handle::Handle;
use crate::keys::render_public_key;
use crate::wire::{MessageId, message_id_text};
pub use estafette_private_entry::ProcessUserUnknown;
use estafette_private_entry::{
    EntryFacts, ITSELF_FROM_INSIDE, is_unsafe_directory, process_user_id,
    require_private_directory, shell_word,
};
#[cfg(test)]
pub(crate) use estafette_trace::DATA_HOME_VARIABLE;
use estafette_trace::{
    BaseDirectoryUnresolvable, PRODUCT_NAME, TEMPORARY_DIRECTORY_VARIABLE, Variable,
    non_empty_variable, xdg_base_directory,
};
pub(crate) use estafette_trace::{
    CARDS_DIRECTORY_VARIABLE, CONFIG_HOME_VARIABLE, ROLLED_OVER_TRACE_SUFFIX,
    RUNTIME_DIRECTORY_VARIABLE,
};
pub use estafette_trace::{
    TraceDirectory, TraceFileKind, TraceFiles, events_trace_file_name, raw_trace_file_name,
    rolled_over_trace_file, trace_file_of,
};
use iroh::PublicKey;

const CONFIG_HOME_UNDER_HOME: &str = ".config";
const SYSTEM_TEMPORARY_DIRECTORY: &str = "/tmp";
pub(crate) const CARDS_SUBDIRECTORY: &str = "cards";
/// The option that names the cards directory, over the variable that does.
pub(crate) const CARDS_DIRECTORY_FLAG: &str = "--cards-dir";
const NETWORKS_SUBDIRECTORY: &str = "networks";
const INFRASTRUCTURE_SUBDIRECTORY: &str = "infra";
const MET_SUBDIRECTORY: &str = "met";
const NETWORK_CONFIG_EXTENSION: &str = "toml";
const OWNER_KEY_EXTENSION: &str = "owner.key";
pub const CARD_EXTENSION: &str = "yaml";
pub(crate) const KEY_EXTENSION: &str = "key";
const CERTIFICATE_EXTENSION: &str = "cert";
const LAST_RECORD_TIMESTAMP_EXTENSION: &str = "ts";
const CERTIFICATE_CACHE_EXTENSION: &str = "certs";
const INBOX_SOCKET_EXTENSION: &str = "sock";
const KEY_LOCK_EXTENSION: &str = "lock";
const RECEIVED_FILES_SUBDIRECTORY: &str = "files";
/// The name, which no key has, of the file that shows whether a lock can be made beside the inbox sockets.
const KEY_LOCK_TRIAL: &str = "trial";
const MET_MEMBERS_EXTENSION: &str = "jsonl";

/// The operations on directories that `Directories::establish` performs, supplied by the composition root.
pub trait DirectoryFilesystem {
    /// Creates the directory with mode 0700 and its missing parents, leaving an existing directory untouched.
    ///
    /// # Errors
    ///
    /// Fails when a directory cannot be created or a non-directory is in the way.
    fn create_private_directory(&self, path: &Path) -> io::Result<()>;

    /// The numeric id of the user who uses the filesystem.
    fn user_id(&self) -> u32;

    /// The path from the root, a relative one being meant from the directory where this process runs.
    ///
    /// # Errors
    ///
    /// Fails when the path is empty, or is relative and that directory cannot be told.
    fn whole_path(&self, path: &Path) -> io::Result<PathBuf>;
}

/// What the trial of a card does on a file system beside making directories, supplied by the composition root.
pub trait TrialFilesystem: DirectoryFilesystem {
    /// Tells whether nothing, not even a link, stands at a path that can be looked at.
    fn nothing_stands_at(&self, path: &Path) -> bool;

    /// Removes the file, counting one that is not there as removed.
    ///
    /// # Errors
    ///
    /// Fails when the file stands and cannot be removed.
    fn remove_file_if_present(&self, path: &Path) -> io::Result<()>;

    /// Removes the empty directory, counting one that is not there as removed.
    ///
    /// # Errors
    ///
    /// Fails when the directory stands and holds an entry or cannot be removed.
    fn remove_directory_if_present(&self, path: &Path) -> io::Result<()>;
}

/// The reads of a path, supplied by the composition root.
pub trait FileTextReader {
    /// Returns the text of a file.
    ///
    /// # Errors
    ///
    /// Fails when the file cannot be read as UTF-8 text.
    fn read_text(&self, path: &Path) -> io::Result<String>;

    /// Tells whether a file or directory exists at the path.
    ///
    /// # Errors
    ///
    /// Fails when existence cannot be determined.
    fn path_exists(&self, path: &Path) -> io::Result<bool>;
}

/// Whether the user may not enter a directory on the way to the path, and so cannot learn what stands there.
pub(crate) fn is_out_of_reach(path: &Path, filesystem: &(impl FileTextReader + ?Sized)) -> bool {
    filesystem
        .path_exists(path)
        .is_err_and(|failure| tells_of_a_closed_directory(&failure))
}

/// The directory that keeps the user from what stands or belongs in another, or that one itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InTheWay {
    /// One above it that the user may not enter.
    Closed(PathBuf),
    /// The nearest one above it that stands, which the user may enter and not write in.
    Unwritable(PathBuf),
    /// The nearest one that stands, itself or above it, on a disk that is mounted read-only.
    OnReadOnlyDisk(PathBuf),
    /// Itself, which stands and withholds what the user asks of it.
    ClosedItself(PathBuf),
}

impl InTheWay {
    /// The directory in the way where the system failed so to read or to make the directory or what it holds, none where the failure is of no mode and no read-only disk.
    pub(crate) fn of(
        directory: &Path,
        failure: &io::Error,
        filesystem: &(impl FileTextReader + ?Sized),
    ) -> Option<Self> {
        let nearest_standing = || {
            directory
                .ancestors()
                .find(|above| filesystem.path_exists(above).is_ok_and(|stands| stands))
                .map(Path::to_path_buf)
        };
        if failure.kind() == io::ErrorKind::ReadOnlyFilesystem {
            return nearest_standing().map(Self::OnReadOnlyDisk);
        }
        if !tells_of_a_closed_directory(failure) {
            return None;
        }
        if let Some(closed) = closed_directory_above(directory, filesystem) {
            return Some(Self::Closed(closed));
        }
        let standing = nearest_standing()?;
        Some(if standing == directory {
            Self::ClosedItself(standing)
        } else {
            Self::Unwritable(standing)
        })
    }
}

impl fmt::Display for InTheWay {
    /// What a person does to end it, or, for a disk that takes nothing, that it does not.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Closed(closed) => write!(
                formatter,
                "open {} to the user of this session",
                closed.display()
            ),
            Self::Unwritable(unwritable) => write!(
                formatter,
                "let the user of this session write in {}",
                unwritable.display()
            ),
            Self::OnReadOnlyDisk(standing) => write!(
                formatter,
                "{} is on a disk that is mounted read-only",
                standing.display()
            ),
            Self::ClosedItself(directory) => write!(
                formatter,
                "open {} to the user of this session alone",
                directory.display()
            ),
        }
    }
}

/// The refusal with what a person does to end it where a directory is in the way of the one the system failed at, and as it stands where none is.
pub(crate) fn told_with_its_act(
    told: &impl fmt::Display,
    directory: &Path,
    failure: &io::Error,
    filesystem: &impl FileTextReader,
) -> String {
    InTheWay::of(directory, failure, filesystem).map_or_else(
        || told.to_string(),
        |in_the_way| format!("{told}; {in_the_way}"),
    )
}

/// The first directory above the path, from the root down, that the user may not enter, none where nothing above it is closed.
pub(crate) fn closed_directory_above(
    path: &Path,
    filesystem: &(impl FileTextReader + ?Sized),
) -> Option<PathBuf> {
    path.ancestors()
        .skip(1)
        .filter(|above| is_out_of_reach(&above.join(ITSELF_FROM_INSIDE), filesystem))
        .last()
        .map(Path::to_path_buf)
}

/// Whether the failure to read is that of a directory the user may not list or enter.
pub(crate) fn tells_of_a_closed_directory(unread: &io::Error) -> bool {
    unread.kind() == io::ErrorKind::PermissionDenied
}

impl FileTextReader for OperatingSystemFilesystem {
    /// Reads the file with `fs::read_to_string`.
    fn read_text(&self, path: &Path) -> io::Result<String> {
        fs::read_to_string(path)
    }

    /// Asks the operating system whether the path exists.
    fn path_exists(&self, path: &Path) -> io::Result<bool> {
        path.try_exists()
    }
}

/// The operating system's filesystem, used by one process user.
#[derive(Clone, Copy, Debug)]
pub struct OperatingSystemFilesystem {
    user_id: u32,
    pub(crate) lock_clock: ThreadClock,
}

impl OperatingSystemFilesystem {
    /// The filesystem as the user of this process uses it.
    ///
    /// # Errors
    ///
    /// Fails when the user of this process cannot be learned.
    pub fn of_this_process() -> Result<Self, ProcessUserUnknown> {
        Ok(Self {
            user_id: process_user_id()?,
            lock_clock: ThreadClock,
        })
    }

    /// Refuses an existing entry at the path that is not a private directory of this user, creating and changing nothing, and passes a path where nothing exists.
    ///
    /// # Errors
    ///
    /// Fails with the refusal inside the error when the entry is unsafe, or with the operating system's error when it cannot be inspected.
    pub(crate) fn require_absent_or_private_directory(self, path: &Path) -> io::Result<()> {
        match EntryFacts::at(path) {
            Err(failure) if failure.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(failure) => Err(failure),
            Ok(facts) => Ok(require_private_directory(self.user_id, path, facts)?),
        }
    }
}

impl DirectoryFilesystem for OperatingSystemFilesystem {
    fn create_private_directory(&self, path: &Path) -> io::Result<()> {
        estafette_private_entry::create_private_directory(self.user_id, path)
    }

    fn user_id(&self) -> u32 {
        self.user_id
    }

    fn whole_path(&self, path: &Path) -> io::Result<PathBuf> {
        std::path::absolute(path)
    }
}

impl TrialFilesystem for OperatingSystemFilesystem {
    fn nothing_stands_at(&self, path: &Path) -> bool {
        matches!(fs::symlink_metadata(path), Err(failure) if failure.kind() == io::ErrorKind::NotFound)
    }

    fn remove_file_if_present(&self, path: &Path) -> io::Result<()> {
        estafette_private_entry::remove_file_if_present(path)
    }

    fn remove_directory_if_present(&self, path: &Path) -> io::Result<()> {
        match fs::remove_dir(path) {
            Err(failure) if failure.kind() == io::ErrorKind::NotFound => Ok(()),
            removed => removed,
        }
    }
}

/// A directory could not be resolved or created.
#[derive(Debug)]
pub enum DirectoriesError {
    BaseUnresolvable(BaseDirectoryUnresolvable),
    CreationFailed {
        path: PathBuf,
        source: io::Error,
    },
    RuntimeCreationFailed {
        path: PathBuf,
        source: io::Error,
    },
    /// The cards directory is not given from the root, and the directory it is meant from cannot be told.
    CardsOfUnknownPlace {
        path: PathBuf,
        source: io::Error,
    },
}

impl fmt::Display for DirectoriesError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BaseUnresolvable(unresolvable) => write!(formatter, "{unresolvable}"),
            Self::CreationFailed { path, source } => {
                write!(formatter, "cannot create {}: {source}", path.display())
            }
            Self::RuntimeCreationFailed { path, source } => {
                write!(
                    formatter,
                    "cannot create {}: {source}; give the runtime directory another place through {RUNTIME_DIRECTORY_VARIABLE}",
                    path.display()
                )
            }
            Self::CardsOfUnknownPlace { path, source } => write!(
                formatter,
                "cannot tell where the cards directory {} is: {source}; give its path from the root",
                path.display()
            ),
        }
    }
}

impl std::error::Error for DirectoriesError {}

impl From<BaseDirectoryUnresolvable> for DirectoriesError {
    fn from(unresolvable: BaseDirectoryUnresolvable) -> Self {
        Self::BaseUnresolvable(unresolvable)
    }
}

/// Whether the command being run takes a cards directory, and the `--cards-dir` flag it was given when it does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CardsDirectoryOverride {
    Offered(Option<PathBuf>),
    NotOffered,
}

/// What a base directory that cannot be written does to a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnwritableBase {
    EndsTheCommand,
    IsDoneWithout,
}

/// What each of the three base directories does to a command where it cannot be written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnwritableBases {
    pub config: UnwritableBase,
    pub data: UnwritableBase,
    pub runtime: UnwritableBase,
}

/// The option that gives a command the cards directory, as it is typed after that command.
#[must_use]
pub(crate) fn option_naming_the_cards_directory(cards_directory: &Path) -> String {
    format!(" {CARDS_DIRECTORY_FLAG} {}", shell_word(cards_directory))
}

/// The three base directories and the cards directory of one run, and every path derived from them.
#[derive(Debug, Clone)]
pub struct Directories {
    config: PathBuf,
    data: PathBuf,
    runtime: PathBuf,
    cards: PathBuf,
    cards_are_named_by_the_flag: bool,
}

/// The name of a network's configuration file.
pub(crate) fn network_config_file_name(network: &Handle) -> String {
    format!("{}.{NETWORK_CONFIG_EXTENSION}", network.as_str())
}

/// The name of the file holding the owner secret key of a network.
pub(crate) fn owner_key_file_name(network: &Handle) -> String {
    format!("{}.{OWNER_KEY_EXTENSION}", network.as_str())
}

/// The name of the file holding the key of this host for a network.
pub(crate) fn host_key_file_name(network: &Handle) -> String {
    format!("{}.{KEY_EXTENSION}", network.as_str())
}

/// The name of the file holding the certificate of this host for a network.
pub(crate) fn host_certificate_file_name(network: &Handle) -> String {
    format!("{}.{CERTIFICATE_EXTENSION}", network.as_str())
}

impl Directories {
    /// Resolves the base directories, creates them with mode 0700, and applies the cards directory override of a command that offers one.
    ///
    /// # Errors
    ///
    /// Fails when a base cannot be resolved or created.
    pub fn establish(
        environment: impl Fn(Variable) -> Option<OsString>,
        filesystem: &impl DirectoryFilesystem,
        cards_directory_override: CardsDirectoryOverride,
    ) -> Result<Self, DirectoriesError> {
        Self::establish_where_writable(
            environment,
            filesystem,
            cards_directory_override,
            UnwritableBases {
                config: UnwritableBase::EndsTheCommand,
                data: UnwritableBase::EndsTheCommand,
                runtime: UnwritableBase::EndsTheCommand,
            },
        )
    }

    /// Establishes the directories, leaving out each one that the disk cannot take and the command does without.
    ///
    /// # Errors
    ///
    /// Fails when a base cannot be resolved, or cannot be created and is needed.
    pub fn establish_where_writable(
        environment: impl Fn(Variable) -> Option<OsString>,
        filesystem: &impl DirectoryFilesystem,
        cards_directory_override: CardsDirectoryOverride,
        unwritable: UnwritableBases,
    ) -> Result<Self, DirectoriesError> {
        let config =
            xdg_base_directory(&environment, CONFIG_HOME_VARIABLE, CONFIG_HOME_UNDER_HOME)?
                .join(PRODUCT_NAME);
        let data = estafette_trace::data_base_directory(&environment)?;
        let cards_are_named_by_the_flag = matches!(
            cards_directory_override,
            CardsDirectoryOverride::Offered(Some(_))
        );
        let named_cards = match cards_directory_override {
            CardsDirectoryOverride::Offered(flag) => {
                flag.or_else(|| non_empty_variable(&environment, CARDS_DIRECTORY_VARIABLE))
            }
            CardsDirectoryOverride::NotOffered => None,
        };
        let named_cards = named_cards
            .map(|path| {
                filesystem
                    .whole_path(&path)
                    .map_err(|source| DirectoriesError::CardsOfUnknownPlace { path, source })
            })
            .transpose()?;
        let directories = Self {
            cards: named_cards.unwrap_or_else(|| data.join(CARDS_SUBDIRECTORY)),
            cards_are_named_by_the_flag,
            config,
            data,
            runtime: runtime_parent(&environment)
                .join(format!("{PRODUCT_NAME}-{}", filesystem.user_id())),
        };
        directories.make_bases_where_writable(filesystem, unwritable)?;
        Ok(directories)
    }

    /// Makes each base directory that is missing, private to the user, leaving out one that the disk cannot take and the command does without.
    ///
    /// # Errors
    ///
    /// Fails when a base stands and is not private, or cannot be made and is needed.
    pub fn make_bases_where_writable(
        &self,
        filesystem: &impl DirectoryFilesystem,
        unwritable: UnwritableBases,
    ) -> Result<(), DirectoriesError> {
        create_base_directory_where_writable(filesystem, &self.config, unwritable.config)?;
        create_base_directory_where_writable(filesystem, &self.data, unwritable.data)?;
        create_runtime_directory(filesystem, &self.runtime, unwritable.runtime)
    }

    /// The directory of the network files.
    #[must_use]
    pub fn networks_directory(&self) -> PathBuf {
        self.config.join(NETWORKS_SUBDIRECTORY)
    }

    /// Every directory in which a file or a directory is named after a network.
    pub(crate) fn directories_of_networks(&self) -> [PathBuf; 3] {
        [
            self.networks_directory(),
            self.met_directory(),
            self.cards.clone(),
        ]
    }

    /// The network configuration file of a network.
    #[must_use]
    pub fn network_config_file(&self, network: &Handle) -> PathBuf {
        self.networks_directory()
            .join(network_config_file_name(network))
    }

    /// The file holding the owner secret key of a network.
    #[must_use]
    pub fn owner_key_file(&self, network: &Handle) -> PathBuf {
        self.networks_directory().join(owner_key_file_name(network))
    }

    /// The data directory where the cards stand beneath it, none where they are kept in a directory of their own.
    #[must_use]
    pub(crate) fn data_directory_of_cards(&self) -> Option<&Path> {
        self.cards.starts_with(&self.data).then_some(&*self.data)
    }

    /// The directory holding the cards of a network.
    #[must_use]
    pub fn cards_directory(&self, network: &Handle) -> PathBuf {
        self.cards.join(network.as_str())
    }

    /// The cards directory where it is another than the default one.
    fn cards_directory_named(&self) -> Option<&Path> {
        (self.cards != self.data.join(CARDS_SUBDIRECTORY)).then_some(&*self.cards)
    }

    /// The option that gives another command the cards directory of this one, as it is typed after that command, empty for the default directory.
    #[must_use]
    pub(crate) fn cards_directory_option(&self) -> String {
        self.cards_directory_named()
            .map_or_else(String::new, option_naming_the_cards_directory)
    }

    /// The settings by which a command of the keeper works on the network with the cards directory of this run, as they are typed before that command, empty for the network `local` and the default directory.
    pub(crate) fn settings_for_the_keeper(&self, network: &Handle) -> String {
        let network_setting = (*network != Handle::local_network())
            .then(|| format!("{}={} ", Variable::Network, network.as_str()));
        let cards_setting = self
            .cards_directory_named()
            .map(|cards| format!("{CARDS_DIRECTORY_VARIABLE}={} ", shell_word(cards)));
        network_setting.into_iter().chain(cards_setting).collect()
    }

    /// What a person does to have cards where their own directory takes none, by the option where this run was given it, since it overrides the variable.
    pub(crate) fn have_cards_elsewhere(&self) -> String {
        let named_by = if self.cards_are_named_by_the_flag {
            format!(
                "`{CARDS_DIRECTORY_FLAG}`, or through {CARDS_DIRECTORY_VARIABLE} where a session is started without that option"
            )
        } else {
            CARDS_DIRECTORY_VARIABLE.to_string()
        };
        format!("give the cards another directory through {named_by}")
    }

    /// The file of a card.
    #[must_use]
    pub fn card_file(&self, network: &Handle, card: &Handle) -> PathBuf {
        self.card_path(network, card, CARD_EXTENSION)
    }

    /// The sidecar key file of a card.
    #[must_use]
    pub fn card_sidecar_file(&self, network: &Handle, card: &Handle) -> PathBuf {
        self.card_path(network, card, KEY_EXTENSION)
    }

    /// The bootstrap node key file of this host for a network.
    #[must_use]
    pub fn infrastructure_key_file(&self, network: &Handle) -> PathBuf {
        self.infrastructure_path(&host_key_file_name(network))
    }

    /// The host certificate file of this host for a network.
    #[must_use]
    pub fn infrastructure_certificate_file(&self, network: &Handle) -> PathBuf {
        self.infrastructure_path(&host_certificate_file_name(network))
    }

    /// The file holding the last record timestamp this host sent on a network.
    #[must_use]
    pub fn infrastructure_last_record_timestamp_file(&self, network: &Handle) -> PathBuf {
        self.infrastructure_path(&format!(
            "{}.{LAST_RECORD_TIMESTAMP_EXTENSION}",
            network.as_str()
        ))
    }

    /// The relay certificate cache directory of this host for a network.
    #[must_use]
    pub fn infrastructure_certificate_cache_directory(&self, network: &Handle) -> PathBuf {
        self.infrastructure_path(&format!(
            "{}.{CERTIFICATE_CACHE_EXTENSION}",
            network.as_str()
        ))
    }

    /// The directory of what the keeper keeps of the members met, apart from the cards, which an older estafette reads whole.
    #[must_use]
    pub fn met_directory(&self) -> PathBuf {
        self.data.join(MET_SUBDIRECTORY)
    }

    /// The file of the lines kept of the members met on a network.
    #[must_use]
    pub fn met_members_file(&self, network: &Handle) -> PathBuf {
        self.met_directory()
            .join(format!("{}.{MET_MEMBERS_EXTENSION}", network.as_str()))
    }

    /// The directory holding the inbox sockets of this user's processes.
    #[must_use]
    pub(crate) fn runtime_directory(&self) -> &Path {
        &self.runtime
    }

    /// The inbox socket of the process with the given process id.
    #[must_use]
    pub fn inbox_socket_file(&self, process_id: u32) -> PathBuf {
        self.runtime
            .join(format!("{process_id}.{INBOX_SOCKET_EXTENSION}"))
    }

    /// The directory holding the files that arrived at this user's processes.
    #[must_use]
    pub(crate) fn received_files_directory(&self) -> PathBuf {
        self.runtime.join(RECEIVED_FILES_SUBDIRECTORY)
    }

    /// The directory holding the one file that arrived by the transfer.
    #[must_use]
    pub(crate) fn received_file_directory(&self, transfer: MessageId) -> PathBuf {
        self.received_files_directory()
            .join(message_id_text(transfer))
    }

    /// The file whose lock the one session of the member with the public key holds on this machine.
    #[must_use]
    pub(crate) fn key_lock_file(&self, public_key: &PublicKey) -> PathBuf {
        self.key_lock_path(&render_public_key(public_key))
    }

    /// The file by whose lock a start tells whether one can be made.
    #[must_use]
    pub(crate) fn key_lock_trial_file(&self) -> PathBuf {
        self.key_lock_path(KEY_LOCK_TRIAL)
    }

    /// The path of the lock file of the name in the runtime directory.
    fn key_lock_path(&self, name: &str) -> PathBuf {
        self.runtime.join(format!("{name}.{KEY_LOCK_EXTENSION}"))
    }

    /// The path of the card's file of the extension in the network's cards directory.
    fn card_path(&self, network: &Handle, card: &Handle, extension: &str) -> PathBuf {
        self.cards_directory(network)
            .join(format!("{}.{extension}", card.as_str()))
    }

    /// The path of the infrastructure file of the name in the data directory.
    fn infrastructure_path(&self, file_name: &str) -> PathBuf {
        self.data.join(INFRASTRUCTURE_SUBDIRECTORY).join(file_name)
    }
}

/// The directory that holds the runtime directory, by the environment's variables in their order of precedence.
fn runtime_parent(environment: &impl Fn(Variable) -> Option<OsString>) -> PathBuf {
    non_empty_variable(environment, RUNTIME_DIRECTORY_VARIABLE)
        .or_else(|| non_empty_variable(environment, TEMPORARY_DIRECTORY_VARIABLE))
        .unwrap_or_else(|| PathBuf::from(SYSTEM_TEMPORARY_DIRECTORY))
}

/// Creates the base directory, or does without it where the disk cannot take it and the command needs none; a directory that stands and is not private is refused either way.
fn create_base_directory_where_writable(
    filesystem: &impl DirectoryFilesystem,
    path: &Path,
    unwritable: UnwritableBase,
) -> Result<(), DirectoriesError> {
    match create_base_directory(filesystem, path) {
        Err(DirectoriesError::CreationFailed { source, .. })
            if unwritable == UnwritableBase::IsDoneWithout && !is_unsafe_directory(&source) =>
        {
            Ok(())
        }
        created => created,
    }
}

/// Creates the runtime directory as every base directory is created, its refusal naming the variable that gives it another place where the disk cannot take it.
fn create_runtime_directory(
    filesystem: &impl DirectoryFilesystem,
    path: &Path,
    unwritable: UnwritableBase,
) -> Result<(), DirectoriesError> {
    create_base_directory_where_writable(filesystem, path, unwritable).map_err(|failure| {
        match failure {
            DirectoriesError::CreationFailed { path, source } if !is_unsafe_directory(&source) => {
                DirectoriesError::RuntimeCreationFailed { path, source }
            }
            refused => refused,
        }
    })
}

/// Creates the base directory private to the user, naming the path when it fails.
fn create_base_directory(
    filesystem: &impl DirectoryFilesystem,
    path: &Path,
) -> Result<(), DirectoriesError> {
    filesystem
        .create_private_directory(path)
        .map_err(|source| DirectoriesError::CreationFailed {
            path: path.to_path_buf(),
            source,
        })
}

#[cfg(test)]
#[path = "scratch_environment.rs"]
mod scratch_environment;

#[cfg(test)]
pub(crate) mod scratch {
    pub use super::scratch_environment::{CONFIG_BASE_UNDER_ROOT, scratch_environment};
    use super::scratch_environment::{DATA_BASE_UNDER_ROOT, RUNTIME_BASE_UNDER_ROOT};
    use super::{DirectoryFilesystem, OperatingSystemFilesystem, PRODUCT_NAME};
    use std::ffi::OsString;
    use std::io;
    use std::ops::Deref;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    const RERUN_DIRECTORY_VARIABLE: &str = "ESTAFETTE_TEST_RERUN_DIRECTORY";
    const POSIX_SHELL: &str = "/bin/sh";
    const RERUN_UNDER_UMASK_SCRIPT: &str = "umask \"$2\"; exec \"$0\" --exact \"$1\"";
    const MODULE_PATH_SEPARATOR: &str = "::";
    /// A umask that clears the owner's read bit, which a file created with an owner-only mode would lose.
    pub const OWNER_READ_CLEARING_UMASK: u32 = 0o400;

    pub struct ScratchDirectory(PathBuf);

    impl Deref for ScratchDirectory {
        type Target = Path;

        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl AsRef<Path> for ScratchDirectory {
        fn as_ref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for ScratchDirectory {
        fn drop(&mut self) {
            crate::scratch_removal::remove_when_the_test_ends(&self.0);
        }
    }

    pub fn scratch_directory(module: &str, test_name: &str) -> ScratchDirectory {
        let directory = crate::this_process_directory::fresh_directory_of_this_process_in(
            &std::env::temp_dir(),
            &format!("estafette-{module}-{test_name}"),
        )
        .unwrap();
        ScratchDirectory(directory)
    }

    /// The operating system's files as the user of this process sees them.
    fn filesystem_of_this_process() -> OperatingSystemFilesystem {
        OperatingSystemFilesystem::of_this_process().unwrap()
    }

    /// Creates a directory private to the user of this process on the operating system's files.
    pub fn create_private_directory_of_this_process(path: &Path) -> io::Result<()> {
        filesystem_of_this_process().create_private_directory(path)
    }

    /// The function that creates a directory private to the user of this process on the operating system's files.
    pub fn private_directory_creator_of_this_process() -> impl Fn(&Path) -> io::Result<()> {
        let filesystem = filesystem_of_this_process();
        move |path| filesystem.create_private_directory(path)
    }

    /// The configuration directory the scratch environment gives the root.
    pub fn config_directory_under(root: &Path) -> PathBuf {
        root.join(CONFIG_BASE_UNDER_ROOT).join(PRODUCT_NAME)
    }

    /// The data directory the scratch environment gives the root.
    pub fn data_directory_under(root: &Path) -> PathBuf {
        root.join(DATA_BASE_UNDER_ROOT).join(PRODUCT_NAME)
    }

    /// The runtime directory the scratch environment gives the root and the user.
    pub fn runtime_directory_under(root: &Path, user_id: u32) -> PathBuf {
        root.join(RUNTIME_BASE_UNDER_ROOT)
            .join(format!("{PRODUCT_NAME}-{user_id}"))
    }

    pub fn names_in(directory: &Path) -> Vec<OsString> {
        let mut names: Vec<_> = directory
            .read_dir()
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        names
    }

    /// The directory the parent run handed to this rerun of a test, none in the parent run itself.
    pub fn directory_handed_by_parent() -> Option<PathBuf> {
        std::env::var_os(RERUN_DIRECTORY_VARIABLE).map(PathBuf::from)
    }

    /// Runs the test function again in a child process under the umask, handing it the directory to work in, and fails unless the child exits successfully.
    pub fn rerun_under_umask<Test: Fn()>(_test: Test, umask: u32, directory: &Path) {
        let _apart_from_lock_releases = crate::test_waits::kept_apart_from_child_spawns();
        let path_in_crate = std::any::type_name::<Test>();
        let test_path = path_in_crate
            .split_once(MODULE_PATH_SEPARATOR)
            .map_or(path_in_crate, |(_crate_name, path)| path);
        let child = Command::new(POSIX_SHELL)
            .args(["-c", RERUN_UNDER_UMASK_SCRIPT])
            .arg(std::env::current_exe().unwrap())
            .arg(test_path)
            .arg(format!("{umask:04o}"))
            .env(RERUN_DIRECTORY_VARIABLE, directory)
            .output()
            .unwrap();
        assert!(
            child.status.success(),
            "{}{}",
            String::from_utf8_lossy(&child.stdout),
            String::from_utf8_lossy(&child.stderr)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::scratch::{
        CONFIG_BASE_UNDER_ROOT, ScratchDirectory, config_directory_under, data_directory_under,
        runtime_directory_under, scratch_directory, scratch_environment,
    };
    use super::*;
    use estafette_private_entry::{DirectoryFinding, ExistingDirectoryRefused, UntrustedEntry};
    use estafette_trace::HOME_VARIABLE;
    use std::cell::RefCell;
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    /// The filesystem as the user of this test process uses it.
    fn filesystem_of_this_process() -> OperatingSystemFilesystem {
        OperatingSystemFilesystem::of_this_process().unwrap()
    }

    const FAKE_USER_ID: u32 = 4242;
    const SPEC_PRIVATE_DIRECTORY_MODE: u32 = 0o700;
    const EXISTING_DIRECTORY_MODE: u32 = 0o755;
    const CLOSED_DIRECTORY_MODE: u32 = 0o000;

    type DirectoryUnderRoot = fn(&Path) -> PathBuf;
    const MODE_BITS: u32 = 0o777;

    fn handle(text: &str) -> Handle {
        text.parse().unwrap()
    }

    struct RecordingFilesystem {
        created: RefCell<Vec<PathBuf>>,
    }

    impl RecordingFilesystem {
        fn new() -> Self {
            Self {
                created: RefCell::new(Vec::new()),
            }
        }
    }

    impl DirectoryFilesystem for RecordingFilesystem {
        fn create_private_directory(&self, path: &Path) -> io::Result<()> {
            self.created.borrow_mut().push(path.to_path_buf());
            Ok(())
        }

        fn user_id(&self) -> u32 {
            FAKE_USER_ID
        }

        fn whole_path(&self, path: &Path) -> io::Result<PathBuf> {
            Ok(path.to_path_buf())
        }
    }

    /// A filesystem of a process that runs in the directory, or in one that nobody can tell any more.
    struct RunningIn(Option<&'static str>);

    impl DirectoryFilesystem for RunningIn {
        fn create_private_directory(&self, _path: &Path) -> io::Result<()> {
            Ok(())
        }

        fn user_id(&self) -> u32 {
            FAKE_USER_ID
        }

        fn whole_path(&self, path: &Path) -> io::Result<PathBuf> {
            self.0
                .map(|directory| Path::new(directory).join(path))
                .ok_or_else(|| io::ErrorKind::NotFound.into())
        }
    }

    fn environment_of(pairs: &[(Variable, &str)]) -> impl Fn(Variable) -> Option<OsString> {
        let owned: Vec<(Variable, String)> = pairs
            .iter()
            .map(|(variable, value)| (*variable, (*value).to_owned()))
            .collect();
        move |variable| {
            owned
                .iter()
                .find(|(candidate, _)| *candidate == variable)
                .map(|(_, value)| OsString::from(value))
        }
    }

    fn established(pairs: &[(Variable, &str)]) -> (Directories, Vec<PathBuf>) {
        let filesystem = RecordingFilesystem::new();
        let directories = Directories::establish(
            environment_of(pairs),
            &filesystem,
            CardsDirectoryOverride::Offered(None),
        )
        .unwrap();
        (directories, filesystem.created.into_inner())
    }

    fn scratch_root(test_name: &str) -> ScratchDirectory {
        scratch_directory("dirs", test_name)
    }

    fn mode_of(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & MODE_BITS
    }

    #[test]
    fn session_from_what_it_is_handed_decision_3_a_base_of_another_user_is_done_without_where_it_cannot_be_entered_and_refused_where_it_can()
     {
        let root = scratch_root("base-of-another-user");
        let base = root.join("d/estafette");
        fs::create_dir_all(&base).unwrap();
        let another_user = OperatingSystemFilesystem {
            user_id: filesystem_of_this_process().user_id.wrapping_add(1),
            lock_clock: ThreadClock,
        };
        let established_at = |mode, unwritable| {
            fs::set_permissions(&base, fs::Permissions::from_mode(mode)).unwrap();
            create_base_directory_where_writable(&another_user, &base, unwritable)
        };

        let closed = established_at(CLOSED_DIRECTORY_MODE, UnwritableBase::IsDoneWithout);
        let closed_and_needed =
            established_at(CLOSED_DIRECTORY_MODE, UnwritableBase::EndsTheCommand);
        let open = established_at(SPEC_PRIVATE_DIRECTORY_MODE, UnwritableBase::IsDoneWithout);

        assert!(closed.is_ok(), "{closed:?}");
        let refusal = open.unwrap_err().to_string();
        assert!(refusal.contains("owned by user"), "{refusal}");
        assert_eq!(closed_and_needed.unwrap_err().to_string(), refusal);
    }

    #[test]
    fn config_base_follows_xdg_config_home_spec_3_3() {
        let (directories, created) = established(&[
            (CONFIG_HOME_VARIABLE, "/xc"),
            (DATA_HOME_VARIABLE, "/xd"),
            (RUNTIME_DIRECTORY_VARIABLE, "/xr"),
            (HOME_VARIABLE, "/h"),
        ]);
        assert_eq!(
            directories.network_config_file(&handle("n")),
            Path::new("/xc/estafette/networks/n.toml")
        );
        assert!(created.contains(&PathBuf::from("/xc/estafette")));
    }

    #[test]
    fn config_base_falls_back_to_home_dot_config_spec_3_3() {
        let (directories, created) = established(&[(HOME_VARIABLE, "/h")]);
        assert_eq!(
            directories.network_config_file(&handle("n")),
            Path::new("/h/.config/estafette/networks/n.toml")
        );
        assert!(created.contains(&PathBuf::from("/h/.config/estafette")));
    }

    #[test]
    fn data_base_follows_xdg_data_home_spec_3_3() {
        let (directories, created) =
            established(&[(DATA_HOME_VARIABLE, "/xd"), (CONFIG_HOME_VARIABLE, "/xc")]);
        assert_eq!(
            directories.infrastructure_key_file(&handle("n")),
            Path::new("/xd/estafette/infra/n.key")
        );
        assert!(created.contains(&PathBuf::from("/xd/estafette")));
    }

    #[test]
    fn data_base_falls_back_to_home_local_share_spec_3_3() {
        let (directories, created) = established(&[(HOME_VARIABLE, "/h")]);
        assert_eq!(
            directories.infrastructure_key_file(&handle("n")),
            Path::new("/h/.local/share/estafette/infra/n.key")
        );
        assert!(created.contains(&PathBuf::from("/h/.local/share/estafette")));
    }

    #[test]
    fn runtime_base_follows_xdg_runtime_dir_with_user_id_in_name_spec_3_3() {
        let (directories, created) = established(&[
            (RUNTIME_DIRECTORY_VARIABLE, "/xr"),
            (TEMPORARY_DIRECTORY_VARIABLE, "/t"),
            (HOME_VARIABLE, "/h"),
        ]);
        assert_eq!(
            directories.inbox_socket_file(7001),
            Path::new("/xr/estafette-4242/7001.sock")
        );
        assert!(created.contains(&PathBuf::from("/xr/estafette-4242")));
    }

    #[test]
    fn runtime_base_falls_back_to_tmpdir_spec_3_3() {
        let (directories, _) =
            established(&[(TEMPORARY_DIRECTORY_VARIABLE, "/t"), (HOME_VARIABLE, "/h")]);
        assert_eq!(
            directories.inbox_socket_file(7001),
            Path::new("/t/estafette-4242/7001.sock")
        );
    }

    #[test]
    fn runtime_base_falls_back_to_tmp_spec_3_3() {
        let (directories, created) = established(&[(HOME_VARIABLE, "/h")]);
        assert_eq!(
            directories.inbox_socket_file(7001),
            Path::new("/tmp/estafette-4242/7001.sock")
        );
        assert!(created.contains(&PathBuf::from("/tmp/estafette-4242")));
    }

    #[test]
    fn empty_variables_count_as_unset_spec_3_3() {
        let (directories, _) = established(&[
            (CONFIG_HOME_VARIABLE, ""),
            (DATA_HOME_VARIABLE, ""),
            (RUNTIME_DIRECTORY_VARIABLE, ""),
            (TEMPORARY_DIRECTORY_VARIABLE, ""),
            (HOME_VARIABLE, "/h"),
        ]);
        assert_eq!(
            directories.network_config_file(&handle("n")),
            Path::new("/h/.config/estafette/networks/n.toml")
        );
        assert_eq!(
            directories.infrastructure_key_file(&handle("n")),
            Path::new("/h/.local/share/estafette/infra/n.key")
        );
        assert_eq!(
            directories.inbox_socket_file(1),
            Path::new("/tmp/estafette-4242/1.sock")
        );
    }

    #[test]
    fn missing_home_with_no_xdg_variable_is_refused_naming_the_variable_spec_3_3() {
        let filesystem = RecordingFilesystem::new();
        let failure = Directories::establish(
            environment_of(&[(DATA_HOME_VARIABLE, "/xd")]),
            &filesystem,
            CardsDirectoryOverride::Offered(None),
        )
        .unwrap_err();
        assert_eq!(
            failure.to_string(),
            "XDG_CONFIG_HOME and HOME are both unset or empty: set one of them"
        );
        assert!(filesystem.created.borrow().is_empty());
    }

    #[test]
    fn an_empty_data_variable_with_no_home_is_refused_naming_the_data_variable_spec_3_3() {
        let filesystem = RecordingFilesystem::new();
        let failure = Directories::establish(
            environment_of(&[(CONFIG_HOME_VARIABLE, "/xc"), (DATA_HOME_VARIABLE, "")]),
            &filesystem,
            CardsDirectoryOverride::Offered(None),
        )
        .unwrap_err();
        assert_eq!(
            failure.to_string(),
            "XDG_DATA_HOME and HOME are both unset or empty: set one of them"
        );
        assert!(filesystem.created.borrow().is_empty());
    }

    #[test]
    fn every_file_path_of_spec_3_3_derives_from_the_bases() {
        let (directories, _) = established(&[
            (CONFIG_HOME_VARIABLE, "/c"),
            (DATA_HOME_VARIABLE, "/d"),
            (RUNTIME_DIRECTORY_VARIABLE, "/r"),
        ]);
        assert_eq!(
            directories.network_config_file(&handle("net")),
            Path::new("/c/estafette/networks/net.toml")
        );
        assert_eq!(
            directories.owner_key_file(&handle("net")),
            Path::new("/c/estafette/networks/net.owner.key")
        );
        assert_eq!(
            directories.cards_directory(&handle("net")),
            Path::new("/d/estafette/cards/net")
        );
        assert_eq!(
            directories.card_file(&handle("net"), &handle("alice")),
            Path::new("/d/estafette/cards/net/alice.yaml")
        );
        assert_eq!(
            directories.card_sidecar_file(&handle("net"), &handle("alice")),
            Path::new("/d/estafette/cards/net/alice.key")
        );
        assert_eq!(
            directories.infrastructure_key_file(&handle("net")),
            Path::new("/d/estafette/infra/net.key")
        );
        assert_eq!(
            directories.infrastructure_certificate_file(&handle("net")),
            Path::new("/d/estafette/infra/net.cert")
        );
        assert_eq!(
            directories.infrastructure_last_record_timestamp_file(&handle("net")),
            Path::new("/d/estafette/infra/net.ts")
        );
        assert_eq!(
            directories.infrastructure_certificate_cache_directory(&handle("net")),
            Path::new("/d/estafette/infra/net.certs")
        );
        assert_eq!(
            directories.inbox_socket_file(31337),
            Path::new("/r/estafette-4242/31337.sock")
        );
    }

    #[test]
    fn cards_directory_flag_overrides_environment_and_default_spec_3_3() {
        let filesystem = RecordingFilesystem::new();
        let directories = Directories::establish(
            environment_of(&[
                (DATA_HOME_VARIABLE, "/d"),
                (CARDS_DIRECTORY_VARIABLE, "/from-environment"),
                (HOME_VARIABLE, "/h"),
            ]),
            &filesystem,
            CardsDirectoryOverride::Offered(Some(PathBuf::from("/from-flag"))),
        )
        .unwrap();
        assert_eq!(
            directories.card_file(&handle("net"), &handle("alice")),
            Path::new("/from-flag/net/alice.yaml")
        );
        assert_eq!(
            directories.infrastructure_key_file(&handle("net")),
            Path::new("/d/estafette/infra/net.key")
        );
        assert!(
            !filesystem
                .created
                .borrow()
                .contains(&PathBuf::from("/from-flag"))
        );
    }

    #[test]
    fn a_command_is_told_the_cards_directory_only_when_it_is_not_the_default_one() {
        let option_with = |flag: Option<&str>, variable: &str| {
            Directories::establish(
                environment_of(&[(CARDS_DIRECTORY_VARIABLE, variable), (HOME_VARIABLE, "/h")]),
                &RecordingFilesystem::new(),
                CardsDirectoryOverride::Offered(flag.map(PathBuf::from)),
            )
            .unwrap()
            .cards_directory_option()
        };

        assert_eq!(option_with(None, ""), "");
        assert_eq!(option_with(None, "/from env"), " --cards-dir '/from env'");
        assert_eq!(
            option_with(Some("/ana's"), "/from env"),
            r" --cards-dir '/ana'\''s'"
        );
    }

    /// The directories of a process that runs there and is given a relative cards directory by the flag, or else by the variable.
    fn given_relative_cards(
        filesystem: &RunningIn,
        flag: Option<&str>,
    ) -> Result<Directories, DirectoriesError> {
        Directories::establish(
            environment_of(&[(CARDS_DIRECTORY_VARIABLE, "cards"), (HOME_VARIABLE, "/h")]),
            filesystem,
            CardsDirectoryOverride::Offered(flag.map(PathBuf::from)),
        )
    }

    #[test]
    fn a_relative_cards_directory_is_told_from_the_root_to_whoever_runs_elsewhere() {
        for (flag, option) in [
            (None, " --cards-dir '/w/cards'"),
            (Some("own/cards"), " --cards-dir '/w/own/cards'"),
        ] {
            let directories = given_relative_cards(&RunningIn(Some("/w")), flag).unwrap();

            assert_eq!(directories.cards_directory_option(), option);
        }
    }

    #[test]
    fn a_relative_cards_directory_of_a_process_that_runs_nowhere_is_refused_with_what_to_give() {
        let refused = given_relative_cards(&RunningIn(None), None).unwrap_err();

        assert_eq!(
            refused.to_string(),
            "cannot tell where the cards directory cards is: entity not found; give its path from the root"
        );
    }

    #[test]
    fn a_command_that_offers_no_cards_directory_ignores_the_environment_spec_3_3() {
        let directories = Directories::establish(
            environment_of(&[
                (DATA_HOME_VARIABLE, "/d"),
                (CARDS_DIRECTORY_VARIABLE, "/from-environment"),
                (HOME_VARIABLE, "/h"),
            ]),
            &RecordingFilesystem::new(),
            CardsDirectoryOverride::NotOffered,
        )
        .unwrap();

        assert_eq!(
            directories.card_file(&handle("net"), &handle("alice")),
            Path::new("/d/estafette/cards/net/alice.yaml")
        );
    }

    #[test]
    fn cards_directory_environment_overrides_default_spec_3_3() {
        let (directories, _) = established(&[
            (DATA_HOME_VARIABLE, "/d"),
            (CARDS_DIRECTORY_VARIABLE, "/from-environment"),
            (HOME_VARIABLE, "/h"),
        ]);
        assert_eq!(
            directories.card_sidecar_file(&handle("net"), &handle("alice")),
            Path::new("/from-environment/net/alice.key")
        );
    }

    #[test]
    fn fresh_directories_get_mode_0700_spec_3_3() {
        let root = scratch_root("fresh");
        let directories = Directories::establish(
            scratch_environment(&root),
            &filesystem_of_this_process(),
            CardsDirectoryOverride::Offered(None),
        )
        .unwrap();
        assert_eq!(
            mode_of(&config_directory_under(&root)),
            SPEC_PRIVATE_DIRECTORY_MODE
        );
        assert_eq!(
            mode_of(&data_directory_under(&root)),
            SPEC_PRIVATE_DIRECTORY_MODE
        );
        let runtime_directory = directories
            .inbox_socket_file(1)
            .parent()
            .unwrap()
            .to_path_buf();
        assert_eq!(mode_of(&runtime_directory), SPEC_PRIVATE_DIRECTORY_MODE);
        let user_id = fs::metadata(config_directory_under(&root)).unwrap().uid();
        assert_eq!(runtime_directory, runtime_directory_under(&root, user_id));
    }

    #[test]
    fn existing_private_directories_are_used_as_they_are_spec_3_3() {
        let root = scratch_root("existing");
        let config = config_directory_under(&root);
        let user_id = {
            fs::create_dir_all(&config).unwrap();
            fs::metadata(&config).unwrap().uid()
        };
        let existing = [
            config,
            data_directory_under(&root),
            runtime_directory_under(&root, user_id),
        ];
        for directory in &existing {
            fs::create_dir_all(directory).unwrap();
            fs::set_permissions(
                directory,
                fs::Permissions::from_mode(SPEC_PRIVATE_DIRECTORY_MODE),
            )
            .unwrap();
        }
        Directories::establish(
            scratch_environment(&root),
            &filesystem_of_this_process(),
            CardsDirectoryOverride::Offered(None),
        )
        .unwrap();
        for directory in &existing {
            assert_eq!(mode_of(directory), SPEC_PRIVATE_DIRECTORY_MODE);
        }
    }

    #[test]
    fn every_existing_config_and_data_base_directory_granting_access_beyond_its_owner_is_refused_and_keeps_its_mode()
     {
        let base_directories_under: [(&str, DirectoryUnderRoot); 2] = [
            ("config", config_directory_under),
            ("data", data_directory_under),
        ];
        for (label, base_directory_under) in base_directories_under {
            let root = scratch_root(&format!("loose-{label}"));
            let loose = base_directory_under(&root);
            fs::create_dir_all(&loose).unwrap();
            fs::set_permissions(&loose, fs::Permissions::from_mode(EXISTING_DIRECTORY_MODE))
                .unwrap();

            let failure = Directories::establish(
                scratch_environment(&root),
                &filesystem_of_this_process(),
                CardsDirectoryOverride::Offered(None),
            )
            .unwrap_err();

            assert_eq!(
                failure.to_string(),
                format!(
                    "cannot create {path}: {path} already exists and is mode 0755, which grants access to group or other; it must be a directory of yours with no access for group or other: run `chmod 700 '{path}'`",
                    path = loose.display()
                )
            );
            assert_eq!(mode_of(&loose), EXISTING_DIRECTORY_MODE);
        }
    }

    #[test]
    fn a_refused_existing_directory_is_the_typed_refusal_inside_the_creation_error() {
        let root = scratch_root("typed-refusal");
        let linked = root.join("linked");
        fs::create_dir_all(root.join("target")).unwrap();
        std::os::unix::fs::symlink(root.join("target"), &linked).unwrap();

        let failure = filesystem_of_this_process()
            .create_private_directory(&linked)
            .unwrap_err();

        let refusal = failure
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<ExistingDirectoryRefused>())
            .unwrap();
        assert_eq!(refusal.path, linked);
        assert_eq!(
            refusal.found,
            DirectoryFinding::Untrusted(UntrustedEntry::SymbolicLink)
        );
    }

    #[test]
    fn a_file_in_place_of_the_base_directory_itself_is_refused_naming_the_path_spec_3_3() {
        let root = scratch_root("blocked-leaf");
        fs::create_dir_all(root.join(CONFIG_BASE_UNDER_ROOT)).unwrap();
        fs::write(config_directory_under(&root), b"").unwrap();
        let failure = Directories::establish(
            scratch_environment(&root),
            &filesystem_of_this_process(),
            CardsDirectoryOverride::Offered(None),
        )
        .unwrap_err();
        assert!(matches!(failure, DirectoriesError::CreationFailed { .. }));
        assert!(failure.to_string().starts_with(&format!(
            "cannot create {}",
            config_directory_under(&root).display()
        )));
    }

    #[test]
    fn a_file_in_place_of_a_directory_is_refused_naming_the_path_spec_3_3() {
        let root = scratch_root("blocked");
        fs::write(root.join(CONFIG_BASE_UNDER_ROOT), b"").unwrap();
        let failure = Directories::establish(
            scratch_environment(&root),
            &filesystem_of_this_process(),
            CardsDirectoryOverride::Offered(None),
        )
        .unwrap_err();
        assert!(failure.to_string().starts_with(&format!(
            "cannot create {}",
            config_directory_under(&root).display()
        )));
    }
}
