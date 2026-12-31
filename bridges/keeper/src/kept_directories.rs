//! Where the keeper keeps what says who somebody is: a network's file with its owner's key, each card with the key beside it, and the cards of the members met.

use std::ffi::OsString;
use std::fmt;
use std::io;
use std::path::{Component, Path, PathBuf};

use estafette::dirs::{
    Directories, DirectoriesError, DirectoryFilesystem, KEY_EXTENSION, OperatingSystemFilesystem,
    UnwritableBase, UnwritableBases, create_base_directory_where_writable,
};
use estafette::handle::Handle;
use estafette_private_entry::shell_word;
use estafette_trace::{
    BaseDirectoryUnresolvable, CARDS_DIRECTORY_VARIABLE, CONFIG_HOME_VARIABLE, PRODUCT_NAME,
    Variable, non_empty_variable, xdg_base_directory,
};

use crate::card_trial::TrialFilesystem;
use crate::refusal::A_RUNNING_SERVER_TOO;

const CONFIG_HOME_UNDER_HOME: &str = ".config";
pub const CARDS_SUBDIRECTORY: &str = "cards";
const NETWORKS_SUBDIRECTORY: &str = "networks";
const MET_SUBDIRECTORY: &str = "met";
const NETWORK_CONFIG_EXTENSION: &str = "toml";
const OWNER_KEY_EXTENSION: &str = "owner.key";
const REMOVED_HOSTS_EXTENSION: &str = "removed-hosts";
pub const CARD_EXTENSION: &str = "yaml";
const MET_MEMBERS_EXTENSION: &str = "jsonl";
/// The name of a network's configuration file.
pub fn network_config_file_name(network: &Handle) -> String {
    format!("{}.{NETWORK_CONFIG_EXTENSION}", network.as_str())
}

/// The name of the file holding the owner secret key of a network.
pub fn owner_key_file_name(network: &Handle) -> String {
    format!("{}.{OWNER_KEY_EXTENSION}", network.as_str())
}

/// The name of the file that lists the hosts taken out of a network.
pub fn removed_hosts_file_name(network: &Handle) -> String {
    format!("{}.{REMOVED_HOSTS_EXTENSION}", network.as_str())
}

/// The operations on directories that the keeper performs, supplied by the composition root.
pub trait KeeperFilesystem: DirectoryFilesystem {
    /// The path from the root, a relative one being meant from the directory where this process runs, and without each step into a missing directory and out of it again, which nobody then makes.
    ///
    /// # Errors
    ///
    /// Fails when the path is empty, or is relative and that directory cannot be told.
    fn whole_path(&self, path: &Path) -> io::Result<PathBuf>;
}

impl KeeperFilesystem for OperatingSystemFilesystem {
    fn whole_path(&self, path: &Path) -> io::Result<PathBuf> {
        Ok(std::path::absolute(path)?
            .components()
            .fold(PathBuf::new(), |mut reached, step| {
                if step == Component::ParentDir && self.nothing_stands_at(&reached) {
                    reached.pop();
                } else {
                    reached.push(step);
                }
                reached
            }))
    }
}

/// What each base directory does to a command where it cannot be written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnwritableKeptBases {
    pub config: UnwritableBase,
    pub shared: UnwritableBases,
}

/// Each base directory made, whatever keeps one from being made ending the command.
pub const EVERY_BASE_NEEDED: UnwritableKeptBases = UnwritableKeptBases {
    config: UnwritableBase::EndsTheCommand,
    shared: UnwritableBases {
        data: UnwritableBase::EndsTheCommand,
        runtime: UnwritableBase::EndsTheCommand,
    },
};

/// A directory could not be resolved or created.
#[derive(Debug)]
pub enum KeptDirectoriesError {
    Base(DirectoriesError),
    /// The cards directory is not given from the root, and the directory it is meant from cannot be told.
    CardsOfUnknownPlace {
        path: PathBuf,
        source: io::Error,
    },
}

impl fmt::Display for KeptDirectoriesError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Base(
                failure @ (DirectoriesError::BaseUnresolvable(_)
                | DirectoriesError::RuntimeCreationFailed { .. }),
            ) => write!(formatter, "{failure}. {A_RUNNING_SERVER_TOO}"),
            Self::Base(failure @ DirectoriesError::CreationFailed { .. }) => {
                write!(formatter, "{failure}")
            }
            Self::CardsOfUnknownPlace { path, source } => write!(
                formatter,
                "cannot tell where the cards directory {} is: {source}; give its path from the root. {A_RUNNING_SERVER_TOO}",
                path.display()
            ),
        }
    }
}

impl From<DirectoriesError> for KeptDirectoriesError {
    fn from(failure: DirectoriesError) -> Self {
        Self::Base(failure)
    }
}

impl From<BaseDirectoryUnresolvable> for KeptDirectoriesError {
    fn from(unresolvable: BaseDirectoryUnresolvable) -> Self {
        Self::Base(unresolvable.into())
    }
}

/// The directories of one run of the keeper: that of the networks, that of the cards, and those that it shares with estafette.
#[derive(Debug, Clone)]
pub struct KeptDirectories {
    config: PathBuf,
    cards: PathBuf,
    shared: Directories,
}

impl KeptDirectories {
    /// Resolves the directories and makes each base, leaving out one that the disk cannot take and the command does without.
    ///
    /// # Errors
    ///
    /// Fails when a base cannot be resolved, or cannot be created and is needed.
    pub fn establish_where_writable(
        environment: impl Fn(Variable) -> Option<OsString>,
        filesystem: &impl KeeperFilesystem,
        unwritable: UnwritableKeptBases,
    ) -> Result<Self, KeptDirectoriesError> {
        let config =
            xdg_base_directory(&environment, CONFIG_HOME_VARIABLE, CONFIG_HOME_UNDER_HOME)?
                .join(PRODUCT_NAME);
        let shared = Directories::resolved(&environment, filesystem.user_id())?;
        let named_cards = non_empty_variable(&environment, CARDS_DIRECTORY_VARIABLE)
            .map(|path| {
                filesystem
                    .whole_path(&path)
                    .map_err(|source| KeptDirectoriesError::CardsOfUnknownPlace { path, source })
            })
            .transpose()?;
        let directories = Self {
            config,
            cards: named_cards.unwrap_or_else(|| shared.data_directory().join(CARDS_SUBDIRECTORY)),
            shared,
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
        unwritable: UnwritableKeptBases,
    ) -> Result<(), DirectoriesError> {
        create_base_directory_where_writable(filesystem, &self.config, unwritable.config)?;
        self.shared
            .make_bases_where_writable(filesystem, unwritable.shared)
    }

    /// The directory of the network files.
    #[must_use]
    pub fn networks_directory(&self) -> PathBuf {
        self.config.join(NETWORKS_SUBDIRECTORY)
    }

    /// Every directory in which a file or a directory is named after a network.
    pub fn directories_of_networks(&self) -> [PathBuf; 3] {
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

    /// The file that lists the hosts taken out of a network.
    #[must_use]
    pub fn removed_hosts_file(&self, network: &Handle) -> PathBuf {
        self.networks_directory()
            .join(removed_hosts_file_name(network))
    }

    /// The data directory where the cards stand beneath it, none where they are kept in a directory of their own.
    #[must_use]
    pub fn data_directory_of_cards(&self) -> Option<&Path> {
        self.cards
            .starts_with(self.shared.data_directory())
            .then(|| self.shared.data_directory())
    }

    /// The directory holding the cards of a network.
    #[must_use]
    pub fn cards_directory(&self, network: &Handle) -> PathBuf {
        self.cards.join(network.as_str())
    }

    /// The cards directory where it is another than the default one.
    fn cards_directory_named(&self) -> Option<&Path> {
        (self.cards != self.shared.data_directory().join(CARDS_SUBDIRECTORY))
            .then_some(&*self.cards)
    }

    /// The settings by which a command of the keeper works on the network with the cards directory of this run, as they are typed before that command, empty for the network `local` and the default directory.
    pub fn settings_for_the_keeper(&self, network: &Handle) -> String {
        let network_setting = (*network != Handle::local_network())
            .then(|| format!("{}={} ", Variable::Network, network.as_str()));
        let cards_setting = self
            .cards_directory_named()
            .map(|cards| format!("{CARDS_DIRECTORY_VARIABLE}={} ", shell_word(cards)));
        network_setting.into_iter().chain(cards_setting).collect()
    }

    /// What a person does to have cards where their own directory takes none.
    pub fn have_cards_elsewhere() -> String {
        format!("give the cards another directory through {CARDS_DIRECTORY_VARIABLE}")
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

    /// The directory of what the keeper keeps of the members met, apart from the cards, which an older estafette reads whole.
    #[must_use]
    pub fn met_directory(&self) -> PathBuf {
        self.shared.data_directory().join(MET_SUBDIRECTORY)
    }

    /// The file of the lines kept of the members met on a network.
    #[must_use]
    pub fn met_members_file(&self, network: &Handle) -> PathBuf {
        self.met_directory()
            .join(format!("{}.{MET_MEMBERS_EXTENSION}", network.as_str()))
    }

    /// The path of the card's file of the extension in the network's cards directory.
    fn card_path(&self, network: &Handle, card: &Handle, extension: &str) -> PathBuf {
        self.cards_directory(network)
            .join(format!("{}.{extension}", card.as_str()))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use estafette_trace::{
        DATA_HOME_VARIABLE, HOME_VARIABLE, RUNTIME_DIRECTORY_VARIABLE, TEMPORARY_DIRECTORY_VARIABLE,
    };

    use super::*;
    use crate::scratch_directory::{ScratchDirectory, scratch_directory};
    use crate::scratch_environment::DATA_BASE_UNDER_ROOT;
    use crate::scratch_home::{CONFIG_BASE_UNDER_ROOT, scratch_environment};

    /// The filesystem as the user of this test process uses it.
    fn filesystem_of_this_process() -> OperatingSystemFilesystem {
        OperatingSystemFilesystem::of_this_process().unwrap()
    }

    const FAKE_USER_ID: u32 = 4242;

    const SPEC_PRIVATE_DIRECTORY_MODE: u32 = 0o700;

    const EXISTING_DIRECTORY_MODE: u32 = 0o755;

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

    impl KeeperFilesystem for RecordingFilesystem {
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
    }

    impl KeeperFilesystem for RunningIn {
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

    fn established(pairs: &[(Variable, &str)]) -> (KeptDirectories, Vec<PathBuf>) {
        let filesystem = RecordingFilesystem::new();
        let directories = KeptDirectories::establish_where_writable(
            environment_of(pairs),
            &filesystem,
            EVERY_BASE_NEEDED,
        )
        .unwrap();
        (directories, filesystem.created.into_inner())
    }

    fn scratch_root(test_name: &str) -> ScratchDirectory {
        scratch_directory("dirs", test_name)
    }

    /// Names a base directory under a scratch root.
    type DirectoryUnderRoot = fn(&Path) -> PathBuf;

    /// The directory of the networks that the scratch environment gives the root.
    fn config_directory_under(root: &Path) -> PathBuf {
        root.join(CONFIG_BASE_UNDER_ROOT).join(PRODUCT_NAME)
    }

    /// The data directory that the scratch environment gives the root.
    fn data_directory_under(root: &Path) -> PathBuf {
        root.join(DATA_BASE_UNDER_ROOT).join(PRODUCT_NAME)
    }

    fn mode_of(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & MODE_BITS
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
    }

    #[test]
    fn missing_home_with_no_xdg_variable_is_refused_naming_the_variable_spec_3_3() {
        let filesystem = RecordingFilesystem::new();
        let failure = KeptDirectories::establish_where_writable(
            environment_of(&[(DATA_HOME_VARIABLE, "/xd")]),
            &filesystem,
            EVERY_BASE_NEEDED,
        )
        .unwrap_err();
        assert_eq!(
            failure.to_string(),
            "XDG_CONFIG_HOME and HOME are both unset or empty: set one of them. A server that is running already has to be started again for it."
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
    }

    #[test]
    fn a_command_is_told_the_cards_directory_only_when_it_is_not_the_default_one() {
        let settings_with = |variable: &str| {
            KeptDirectories::establish_where_writable(
                environment_of(&[(CARDS_DIRECTORY_VARIABLE, variable), (HOME_VARIABLE, "/h")]),
                &RecordingFilesystem::new(),
                EVERY_BASE_NEEDED,
            )
            .unwrap()
            .settings_for_the_keeper(&Handle::local_network())
        };

        assert_eq!(settings_with(""), "");
        assert_eq!(
            settings_with("/from env"),
            "ESTAFETTE_CARDS_DIR='/from env' "
        );
        assert_eq!(settings_with("/ana's"), r"ESTAFETTE_CARDS_DIR='/ana'\''s' ");
    }

    /// The directories of a process that runs there and is given a relative cards directory by the variable.
    fn given_relative_cards(
        filesystem: &RunningIn,
    ) -> Result<KeptDirectories, KeptDirectoriesError> {
        KeptDirectories::establish_where_writable(
            environment_of(&[(CARDS_DIRECTORY_VARIABLE, "cards"), (HOME_VARIABLE, "/h")]),
            filesystem,
            EVERY_BASE_NEEDED,
        )
    }

    #[test]
    fn a_relative_cards_directory_is_told_from_the_root_to_whoever_runs_elsewhere() {
        let directories = given_relative_cards(&RunningIn(Some("/w"))).unwrap();

        assert_eq!(
            directories.settings_for_the_keeper(&Handle::local_network()),
            "ESTAFETTE_CARDS_DIR='/w/cards' "
        );
    }

    #[test]
    fn a_relative_cards_directory_of_a_process_that_runs_nowhere_is_refused_with_what_to_give() {
        let refused = given_relative_cards(&RunningIn(None)).unwrap_err();

        assert_eq!(
            refused.to_string(),
            "cannot tell where the cards directory cards is: entity not found; give its path from the root. A server that is running already has to be started again for it."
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
        KeptDirectories::establish_where_writable(
            scratch_environment(&root),
            &filesystem_of_this_process(),
            EVERY_BASE_NEEDED,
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
    }

    #[test]
    fn existing_private_directories_are_used_as_they_are_spec_3_3() {
        let root = scratch_root("existing");
        let existing = [config_directory_under(&root), data_directory_under(&root)];
        for directory in &existing {
            fs::create_dir_all(directory).unwrap();
            fs::set_permissions(
                directory,
                fs::Permissions::from_mode(SPEC_PRIVATE_DIRECTORY_MODE),
            )
            .unwrap();
        }
        KeptDirectories::establish_where_writable(
            scratch_environment(&root),
            &filesystem_of_this_process(),
            EVERY_BASE_NEEDED,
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

            let failure = KeptDirectories::establish_where_writable(
                scratch_environment(&root),
                &filesystem_of_this_process(),
                EVERY_BASE_NEEDED,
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
    fn a_file_in_place_of_the_base_directory_itself_is_refused_naming_the_path_spec_3_3() {
        let root = scratch_root("blocked-leaf");
        fs::create_dir_all(root.join(CONFIG_BASE_UNDER_ROOT)).unwrap();
        fs::write(config_directory_under(&root), b"").unwrap();
        let failure = KeptDirectories::establish_where_writable(
            scratch_environment(&root),
            &filesystem_of_this_process(),
            EVERY_BASE_NEEDED,
        )
        .unwrap_err();
        assert!(matches!(
            failure,
            KeptDirectoriesError::Base(DirectoriesError::CreationFailed { .. })
        ));
        assert!(failure.to_string().starts_with(&format!(
            "cannot create {}",
            config_directory_under(&root).display()
        )));
    }

    #[test]
    fn a_file_in_place_of_a_directory_is_refused_naming_the_path_spec_3_3() {
        let root = scratch_root("blocked");
        fs::write(root.join(CONFIG_BASE_UNDER_ROOT), b"").unwrap();
        let failure = KeptDirectories::establish_where_writable(
            scratch_environment(&root),
            &filesystem_of_this_process(),
            EVERY_BASE_NEEDED,
        )
        .unwrap_err();
        assert!(failure.to_string().starts_with(&format!(
            "cannot create {}",
            config_directory_under(&root).display()
        )));
    }
}
