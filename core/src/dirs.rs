#![expect(
    clippy::disallowed_methods,
    reason = "here the means to a directory is made of the operating system"
)]

use std::ffi::OsString;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use crate::handle::Handle;
use crate::keys::render_public_key;
use crate::wire::{MessageId, message_id_text};
pub use estafette_private_entry::ProcessUserUnknown;
use estafette_private_entry::{
    EntryFacts, is_unsafe_directory, process_user_id, require_private_directory,
};
#[cfg(test)]
pub(crate) use estafette_trace::DATA_HOME_VARIABLE;
use estafette_trace::{
    BaseDirectoryUnresolvable, PRODUCT_NAME, TEMPORARY_DIRECTORY_VARIABLE, Variable,
    non_empty_variable,
};
pub(crate) use estafette_trace::{ROLLED_OVER_TRACE_SUFFIX, RUNTIME_DIRECTORY_VARIABLE};
pub use estafette_trace::{
    TraceDirectory, TraceFileKind, TraceFiles, events_trace_file_name, raw_trace_file_name,
    rolled_over_trace_file, trace_file_of,
};
use iroh::PublicKey;

const SYSTEM_TEMPORARY_DIRECTORY: &str = "/tmp";
const INFRASTRUCTURE_SUBDIRECTORY: &str = "infra";
pub const KEY_EXTENSION: &str = "key";
const CERTIFICATE_EXTENSION: &str = "cert";
const LAST_RECORD_TIMESTAMP_EXTENSION: &str = "ts";
const CERTIFICATE_CACHE_EXTENSION: &str = "certs";
const INBOX_SOCKET_EXTENSION: &str = "sock";
const KEY_LOCK_EXTENSION: &str = "lock";
const RECEIVED_FILES_SUBDIRECTORY: &str = "files";
/// The name, which no key has, of the file that shows whether a lock can be made beside the inbox sockets.
const KEY_LOCK_TRIAL: &str = "trial";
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
}

/// The operating system's filesystem, used by one process user.
#[derive(Clone, Copy, Debug)]
pub struct OperatingSystemFilesystem {
    user_id: u32,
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
}

/// A directory could not be resolved or created.
#[derive(Debug)]
pub enum DirectoriesError {
    BaseUnresolvable(BaseDirectoryUnresolvable),
    CreationFailed { path: PathBuf, source: io::Error },
    RuntimeCreationFailed { path: PathBuf, source: io::Error },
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
        }
    }
}

impl std::error::Error for DirectoriesError {}

impl From<BaseDirectoryUnresolvable> for DirectoriesError {
    fn from(unresolvable: BaseDirectoryUnresolvable) -> Self {
        Self::BaseUnresolvable(unresolvable)
    }
}

/// What a base directory that cannot be written does to a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnwritableBase {
    EndsTheCommand,
    IsDoneWithout,
}

/// What each of the two base directories does to a command where it cannot be written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnwritableBases {
    pub data: UnwritableBase,
    pub runtime: UnwritableBase,
}

/// The two base directories of one run, and every path derived from them.
#[derive(Debug, Clone)]
pub struct Directories {
    data: PathBuf,
    runtime: PathBuf,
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
    /// Resolves the base directories and creates them with mode 0700.
    ///
    /// # Errors
    ///
    /// Fails when a base cannot be resolved or created.
    pub fn establish(
        environment: impl Fn(Variable) -> Option<OsString>,
        filesystem: &impl DirectoryFilesystem,
    ) -> Result<Self, DirectoriesError> {
        Self::establish_where_writable(
            environment,
            filesystem,
            UnwritableBases {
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
        unwritable: UnwritableBases,
    ) -> Result<Self, DirectoriesError> {
        let directories = Self::resolved(environment, filesystem.user_id())?;
        directories.make_bases_where_writable(filesystem, unwritable)?;
        Ok(directories)
    }

    /// The directories of the user as the environment names them, none made.
    ///
    /// # Errors
    ///
    /// Fails when a base cannot be resolved.
    pub fn resolved(
        environment: impl Fn(Variable) -> Option<OsString>,
        user_id: u32,
    ) -> Result<Self, DirectoriesError> {
        Ok(Self {
            data: estafette_trace::data_base_directory(&environment)?,
            runtime: runtime_parent(&environment).join(format!("{PRODUCT_NAME}-{user_id}")),
        })
    }

    /// The data directory.
    #[must_use]
    pub fn data_directory(&self) -> &Path {
        &self.data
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
        create_base_directory_where_writable(filesystem, &self.data, unwritable.data)?;
        create_runtime_directory(filesystem, &self.runtime, unwritable.runtime)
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
///
/// # Errors
///
/// Fails when the directory stands and is not private, or cannot be made and is needed.
pub fn create_base_directory_where_writable(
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
    use super::scratch_environment::RUNTIME_BASE_UNDER_ROOT;
    pub use super::scratch_environment::{DATA_BASE_UNDER_ROOT, scratch_environment};
    use super::{DirectoryFilesystem, OperatingSystemFilesystem, PRODUCT_NAME};
    pub use crate::scratch_directory::{ScratchDirectory, scratch_directory};
    use std::io;
    use std::path::{Path, PathBuf};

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

    /// The data directory the scratch environment gives the root.
    pub fn data_directory_under(root: &Path) -> PathBuf {
        root.join(DATA_BASE_UNDER_ROOT).join(PRODUCT_NAME)
    }

    /// The runtime directory the scratch environment gives the root and the user.
    pub fn runtime_directory_under(root: &Path, user_id: u32) -> PathBuf {
        root.join(RUNTIME_BASE_UNDER_ROOT)
            .join(format!("{PRODUCT_NAME}-{user_id}"))
    }
}

#[cfg(test)]
mod tests {
    use super::scratch::{
        DATA_BASE_UNDER_ROOT, ScratchDirectory, data_directory_under, runtime_directory_under,
        scratch_directory, scratch_environment,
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
        let directories = Directories::establish(environment_of(pairs), &filesystem).unwrap();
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
    fn data_base_follows_xdg_data_home_spec_3_3() {
        let (directories, created) = established(&[(DATA_HOME_VARIABLE, "/xd")]);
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
            (DATA_HOME_VARIABLE, ""),
            (RUNTIME_DIRECTORY_VARIABLE, ""),
            (TEMPORARY_DIRECTORY_VARIABLE, ""),
            (HOME_VARIABLE, "/h"),
        ]);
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
    fn an_empty_data_variable_with_no_home_is_refused_naming_the_data_variable_spec_3_3() {
        let filesystem = RecordingFilesystem::new();
        let failure =
            Directories::establish(environment_of(&[(DATA_HOME_VARIABLE, "")]), &filesystem)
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
            (DATA_HOME_VARIABLE, "/d"),
            (RUNTIME_DIRECTORY_VARIABLE, "/r"),
        ]);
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
    fn fresh_directories_get_mode_0700_spec_3_3() {
        let root = scratch_root("fresh");
        let directories =
            Directories::establish(scratch_environment(&root), &filesystem_of_this_process())
                .unwrap();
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
        let user_id = fs::metadata(data_directory_under(&root)).unwrap().uid();
        assert_eq!(runtime_directory, runtime_directory_under(&root, user_id));
    }

    #[test]
    fn existing_private_directories_are_used_as_they_are_spec_3_3() {
        let root = scratch_root("existing");
        let data = data_directory_under(&root);
        let user_id = {
            fs::create_dir_all(&data).unwrap();
            fs::metadata(&data).unwrap().uid()
        };
        let existing = [data, runtime_directory_under(&root, user_id)];
        for directory in &existing {
            fs::create_dir_all(directory).unwrap();
            fs::set_permissions(
                directory,
                fs::Permissions::from_mode(SPEC_PRIVATE_DIRECTORY_MODE),
            )
            .unwrap();
        }
        Directories::establish(scratch_environment(&root), &filesystem_of_this_process()).unwrap();
        for directory in &existing {
            assert_eq!(mode_of(directory), SPEC_PRIVATE_DIRECTORY_MODE);
        }
    }

    #[test]
    fn an_existing_data_directory_granting_access_beyond_its_owner_is_refused_and_keeps_its_mode() {
        let root = scratch_root("loose-data");
        let loose = data_directory_under(&root);
        fs::create_dir_all(&loose).unwrap();
        fs::set_permissions(&loose, fs::Permissions::from_mode(EXISTING_DIRECTORY_MODE)).unwrap();

        let failure =
            Directories::establish(scratch_environment(&root), &filesystem_of_this_process())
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
        fs::create_dir_all(root.join(DATA_BASE_UNDER_ROOT)).unwrap();
        fs::write(data_directory_under(&root), b"").unwrap();
        let failure =
            Directories::establish(scratch_environment(&root), &filesystem_of_this_process())
                .unwrap_err();
        assert!(matches!(failure, DirectoriesError::CreationFailed { .. }));
        assert!(failure.to_string().starts_with(&format!(
            "cannot create {}",
            data_directory_under(&root).display()
        )));
    }

    #[test]
    fn a_file_in_place_of_a_directory_is_refused_naming_the_path_spec_3_3() {
        let root = scratch_root("blocked");
        fs::write(root.join(DATA_BASE_UNDER_ROOT), b"").unwrap();
        let failure =
            Directories::establish(scratch_environment(&root), &filesystem_of_this_process())
                .unwrap_err();
        assert!(failure.to_string().starts_with(&format!(
            "cannot create {}",
            data_directory_under(&root).display()
        )));
    }
}
