use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;

use estafette::cli::lines::tab_separated_line;
use estafette::dirs::{DirectoryFilesystem, KEY_EXTENSION, OperatingSystemFilesystem};
use estafette::handle::{Handle, HandleError};
use estafette::keys::generate_secret_key;
use estafette::program::KEEPER;
use estafette_private_entry::{
    ITSELF_FROM_INSIDE, is_directory_open_beyond_its_owner, is_unsafe_directory,
};
use iroh::PublicKey;

use crate::card::{Card, CardInvalid, CardUnusable};
use crate::disk_look::LookingAlone;
use crate::in_the_way::FileTextReader;
use crate::kept_directories::{CARD_EXTENSION, KeptDirectories};
use crate::member_refused::CardsKeptAway;
use crate::sidecar::{
    CreationError, InvalidSidecar, SEED_BYTES, SidecarError, create_card,
    require_a_card_can_be_created,
};

/// What the help says of the name of a network that is here.
pub const NETWORK_HELP: &str = "The network's name, `local` unless you made or joined another";

/// Why a card command failed, printed as its message alone.
#[derive(Debug)]
pub enum CardFailure {
    Sidecar(CreationError),
    CardsDirectoryUncreatable {
        path: PathBuf,
        source: io::Error,
    },
    CardUnwritable {
        directory: PathBuf,
        source: io::Error,
    },
    Unreadable {
        path: PathBuf,
        source: io::Error,
    },
    CardNameRefused {
        path: PathBuf,
        source: HandleError,
    },
    CardInvalid {
        path: PathBuf,
        reason: CardInvalid,
    },
    CardUnusable {
        path: PathBuf,
        reason: CardUnusable,
    },
}

impl CardFailure {
    /// The directory whose disk or modes keep a card from being made, with what the system said of it, none where a directory that stands was refused as not private to the user, or where the failure is of no directory.
    pub fn directory_that_takes_no_card(&self) -> Option<(&Path, &io::Error)> {
        match self {
            Self::CardsDirectoryUncreatable { path, source } if !is_unsafe_directory(source) => {
                Some((path, source))
            }
            Self::CardUnwritable { directory, source } => Some((directory, source)),
            Self::CardsDirectoryUncreatable { .. }
            | Self::Sidecar(_)
            | Self::Unreadable { .. }
            | Self::CardNameRefused { .. }
            | Self::CardInvalid { .. }
            | Self::CardUnusable { .. } => None,
        }
    }

    /// The cards kept away by this failure to make one, none where no directory's disk or modes are at fault.
    pub fn kept_away(&self, filesystem: &(impl FileTextReader + ?Sized)) -> Option<CardsKeptAway> {
        let (directory, source) = self.directory_that_takes_no_card()?;
        Some(CardsKeptAway::of(
            self.to_string(),
            directory,
            source,
            filesystem,
        ))
    }

    /// The refusal to make a card, with the act that ends it where a directory's disk or modes are at fault.
    pub fn with_its_act(&self, filesystem: &(impl FileTextReader + ?Sized)) -> String {
        self.kept_away(filesystem)
            .map_or_else(|| self.to_string(), |kept_away| kept_away.to_string())
    }

    /// Whether the failure names the `chmod` that ends it.
    pub fn names_a_chmod(&self) -> bool {
        matches!(self, Self::CardsDirectoryUncreatable { source, .. } if is_directory_open_beyond_its_owner(source))
    }
}

impl fmt::Display for CardFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sidecar(error) => write!(formatter, "{error}"),
            Self::CardsDirectoryUncreatable { path, source } => {
                write!(formatter, "cannot create {}: {source}", path.display())
            }
            Self::CardUnwritable { directory, source } => {
                write!(
                    formatter,
                    "cannot write a card in {}: {source}",
                    directory.display()
                )
            }
            Self::Unreadable { path, source } => {
                write!(formatter, "cannot read {}: {source}", path.display())
            }
            Self::CardNameRefused { path, source } => {
                write!(
                    formatter,
                    "{} is not a valid card name: {source}",
                    path.display()
                )
            }
            Self::CardInvalid { path, reason } => {
                write!(
                    formatter,
                    "{} is not a valid card: {reason}",
                    path.display()
                )
            }
            Self::CardUnusable { path, reason } => {
                write!(formatter, "{} is not usable here: {reason}", path.display())
            }
        }
    }
}

impl CardFailure {
    /// Whether the card was refused because one of its name, or that one's key file, exists.
    pub const fn is_of_an_existing_card(&self) -> bool {
        matches!(self, Self::Sidecar(CreationError::AlreadyExists { .. }))
    }

    /// Whether the card was refused because another holder keeps the lock of the key file that stands without it.
    pub const fn is_of_a_held_key(&self) -> bool {
        matches!(
            self,
            Self::Sidecar(CreationError::StandingKeyUnusable {
                refusal: SidecarError::CardHeld,
                ..
            })
        )
    }
}

/// A card command that could not run, stated for whoever ran it.
#[derive(Debug)]
pub struct CardCommandError(CardFailure);

impl fmt::Display for CardCommandError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

/// The reads the card registry listing performs, supplied by the composition root.
pub trait CardRegistryReader: FileTextReader {
    /// Returns the paths of the entries of a directory.
    ///
    /// # Errors
    ///
    /// Fails when the directory cannot be read; `NotFound` when it does not exist.
    fn read_directory(&self, path: &Path) -> io::Result<Vec<PathBuf>>;
}

impl CardRegistryReader for OperatingSystemFilesystem {
    /// Lists the directory with `fs::read_dir`.
    fn read_directory(&self, path: &Path) -> io::Result<Vec<PathBuf>> {
        fs::read_dir(path)?
            .map(|entry| entry.map(|found| found.path()))
            .collect()
    }
}

/// The keeper's command that makes the name's card in the network, or completes it, in the cards directory of this run.
pub fn card_making_command(
    directories: &KeptDirectories,
    network: &Handle,
    name: &Handle,
) -> String {
    format!(
        "{}{KEEPER} create {}",
        directories.settings_for_the_keeper(network),
        name.as_str()
    )
}

/// Fills the seed of a new key from a secure random source.
pub type SeedSource = Arc<dyn Fn(&mut [u8; SEED_BYTES]) + Send + Sync>;

/// What is wrong with the card's key file, which the caller names before it, with the act that ends it where this program knows one.
pub fn key_file_refusal(
    problem: &SidecarError,
    directories: &KeptDirectories,
    network: &Handle,
    card: &Handle,
) -> String {
    let card_file = directories.card_file(network, card);
    let key_file = directories.card_sidecar_file(network, card);
    let files_in_the_way = match problem {
        SidecarError::Invalid(
            InvalidSidecar::PermissionsNotOwnerReadWrite { .. }
            | InvalidSidecar::KeyAmongOtherBytes
            | InvalidSidecar::TooLongForAKey,
        )
        | SidecarError::CardHeld
        | SidecarError::Io(_) => return problem.with_its_act(&key_file),
        SidecarError::Invalid(InvalidSidecar::Missing) => format!("`{}`", card_file.display()),
        SidecarError::Invalid(
            InvalidSidecar::SeedNotThirtyTwoHexBytes | InvalidSidecar::PublicKeyDiffersFromCard,
        ) => format!("`{}` and `{}`", card_file.display(), key_file.display()),
    };
    format!(
        "{}: restore it from your backup, or move {files_in_the_way} to another place and make the card anew with `{}`, which the others then see as a new member",
        problem,
        card_making_command(directories, network, card)
    )
}

/// Creates the card in the network's cards directory for the key file that stands there without it, else for a key of a fresh seed, returning its public key.
///
/// # Errors
///
/// Fails when the cards directory cannot be created or the card cannot be written.
pub fn create_card_in_registry(
    directories: &KeptDirectories,
    filesystem: &(impl DirectoryFilesystem + ?Sized),
    network: &Handle,
    name: &Handle,
    fill_seed: impl FnOnce(&mut [u8; SEED_BYTES]),
) -> Result<PublicKey, CardFailure> {
    let place = CardPlace::of_the_name(directories, network, name);
    let seed = generate_secret_key(fill_seed).to_bytes();
    write_new_card(&place, filesystem, name, seed)
}

/// Refuses what `create_card_in_registry` would refuse of the directories and of the files that stand in them, and makes nothing.
///
/// # Errors
///
/// Fails as the creation of the card would.
pub fn require_card_can_be_created_in_registry(
    directories: &KeptDirectories,
    looking: LookingAlone,
    network: &Handle,
    name: &Handle,
) -> Result<(), CardFailure> {
    let place = CardPlace::of_the_name(directories, network, name);
    place.directories.make(&looking)?;
    require_a_card_can_be_created(&place.card_file, &place.key_file)
        .and_then(|()| Ok(looking.require_file_is_taken(&place.key_file)?))
        .map_err(|failure| place.failure_of(failure))
}

/// A directory a card needs, by the path a failure names, and where it is made, which is elsewhere in a trial alone.
pub struct NeededDirectory {
    pub named: PathBuf,
    pub made_at: PathBuf,
}

impl NeededDirectory {
    /// Makes the directory private to the user, or refuses one that stands and is not.
    ///
    /// # Errors
    ///
    /// Fails naming the needed directory when it cannot be created or is not private to the user.
    pub fn make(
        &self,
        filesystem: &(impl DirectoryFilesystem + ?Sized),
    ) -> Result<(), CardFailure> {
        filesystem
            .create_private_directory(&self.made_at)
            .map_err(|source| CardFailure::CardsDirectoryUncreatable {
                path: self.named.clone(),
                source,
            })
    }
}

/// The directories a card needs: the cards directory of its network, and the data directory where that stands beneath it.
struct CardDirectories {
    data: Option<NeededDirectory>,
    cards: NeededDirectory,
}

impl CardDirectories {
    /// The directories of the network's cards, each made where the function says.
    fn of(
        directories: &KeptDirectories,
        network: &Handle,
        made_at: impl Fn(&Path) -> PathBuf,
    ) -> Self {
        let needed = |directory: &Path| NeededDirectory {
            named: directory.to_path_buf(),
            made_at: made_at(directory),
        };
        Self {
            data: directories.data_directory_of_cards().map(needed),
            cards: needed(&directories.cards_directory(network)),
        }
    }

    /// Makes each that is missing.
    fn make(&self, filesystem: &(impl DirectoryFilesystem + ?Sized)) -> Result<(), CardFailure> {
        self.data
            .iter()
            .chain([&self.cards])
            .try_for_each(|directory| directory.make(filesystem))
    }
}

/// Makes the cards directory of the network as the making of a card does, and returns it.
///
/// # Errors
///
/// Fails when a directory cannot be created or is not private to the user.
pub fn make_cards_directory(
    directories: &KeptDirectories,
    filesystem: &(impl DirectoryFilesystem + ?Sized),
    network: &Handle,
) -> Result<PathBuf, CardFailure> {
    let needed = CardDirectories::of(directories, network, Path::to_path_buf);
    needed.make(filesystem)?;
    Ok(needed.cards.named)
}

/// Where a new card is written: the directories it needs, and its two files in the cards directory.
pub struct CardPlace {
    directories: CardDirectories,
    pub card_file: PathBuf,
    pub key_file: PathBuf,
}

impl CardPlace {
    /// The place of the name's card in the cards directory of the network.
    fn of_the_name(directories: &KeptDirectories, network: &Handle, name: &Handle) -> Self {
        Self::of(
            directories,
            network,
            &directories.card_file(network, name),
            &directories.card_sidecar_file(network, name),
            Path::to_path_buf,
        )
    }

    /// The place of the two files in the cards directory of the network, each path made where the function says.
    pub fn of(
        directories: &KeptDirectories,
        network: &Handle,
        card_file: &Path,
        key_file: &Path,
        made_at: impl Fn(&Path) -> PathBuf,
    ) -> Self {
        Self {
            card_file: made_at(card_file),
            key_file: made_at(key_file),
            directories: CardDirectories::of(directories, network, made_at),
        }
    }

    /// The cards directory.
    pub const fn cards(&self) -> &NeededDirectory {
        &self.directories.cards
    }

    /// The failure to create the card here, one of the disk naming the cards directory.
    fn failure_of(&self, failure: CreationError) -> CardFailure {
        match failure {
            CreationError::Io(source) => CardFailure::CardUnwritable {
                directory: self.cards().named.clone(),
                source,
            },
            CreationError::AlreadyExists { .. } | CreationError::StandingKeyUnusable { .. } => {
                CardFailure::Sidecar(failure)
            }
        }
    }
}

/// Makes the directories of the place and writes the card there.
///
/// # Errors
///
/// Fails when a directory cannot be created or is not private to the user, or the card cannot be written.
pub fn write_new_card(
    place: &CardPlace,
    filesystem: &(impl DirectoryFilesystem + ?Sized),
    name: &Handle,
    seed: [u8; SEED_BYTES],
) -> Result<PublicKey, CardFailure> {
    place.directories.make(filesystem)?;
    create_card(&place.card_file, &place.key_file, name, seed)
        .map_err(|failure| place.failure_of(failure))
}

/// The cards of a network: the lines of those that can be used, and a sentence on each that cannot.
pub struct Listing {
    /// The name and the public key of each usable card, one card a line, in card name order.
    pub lines: String,
    /// What is wrong with each other card and what to do, one card a line, in path order.
    pub passed_over: String,
}

/// Lists the cards of the network, passing over each that cannot be used with what is wrong and what to do in the words of the program.
///
/// # Errors
///
/// Returns [`CardCommandError`] naming the directory that cannot be read.
pub fn listing(
    filesystem: &impl CardRegistryReader,
    directories: &KeptDirectories,
    network: &Handle,
) -> Result<Listing, CardCommandError> {
    let mut described =
        described_cards(filesystem, directories, network).map_err(CardCommandError)?;
    described.sort_by(|first, second| first.file.cmp(&second.file));
    let mut lines_by_card_name = BTreeMap::new();
    let mut passed_over = String::new();
    for DescribedCard { file, description } in described {
        match description {
            Ok((name, line)) => {
                lines_by_card_name.insert(name, line);
            }
            Err(fault) => passed_over.push_str(&tab_separated_line(&[&format!(
                "not listed: {}: {}",
                fault,
                act_on_an_unusable_card(&fault, &file, filesystem, directories, network)
            )])),
        }
    }
    Ok(Listing {
        lines: lines_by_card_name.into_values().collect(),
        passed_over,
    })
}

/// What a person does about the card file that cannot be used, by its fault.
fn act_on_an_unusable_card(
    fault: &CardFailure,
    card_file: &Path,
    filesystem: &impl CardRegistryReader,
    directories: &KeptDirectories,
    network: &Handle,
) -> String {
    let Ok(name) = card_name_of(card_file) else {
        return String::from("give it the name of its member, or move it to another place");
    };
    let unread = if let CardFailure::Unreadable { source, .. } = fault {
        Some(source.kind())
    } else {
        None
    };
    let mend = match unread {
        Some(io::ErrorKind::NotFound) => "put back the file that this link leads to",
        Some(io::ErrorKind::PermissionDenied) => "open it to your user",
        Some(_) | None => "mend it",
    };
    let key_stands = filesystem
        .path_exists(&directories.card_sidecar_file(network, &name))
        .is_ok_and(|stands| stands);
    format!(
        "{mend}, or move it to another place and run `{}`, which {}",
        card_making_command(directories, network, &name),
        if key_stands {
            "gives the key kept beside it a new card"
        } else {
            "makes a new member"
        }
    )
}

/// A card file with the name and the line of its card, or with what is wrong with it.
struct DescribedCard {
    file: PathBuf,
    description: Result<(String, String), CardFailure>,
}

/// Each card file of the network, described by itself.
fn described_cards(
    filesystem: &impl CardRegistryReader,
    directories: &KeptDirectories,
    network: &Handle,
) -> Result<Vec<DescribedCard>, CardFailure> {
    let card_files = card_files_of(filesystem, directories, network).map_err(|source| {
        CardFailure::Unreadable {
            path: directories.cards_directory(network),
            source,
        }
    })?;
    Ok(card_files
        .into_iter()
        .map(|file| DescribedCard {
            description: describe_card_file(filesystem, &file, network),
            file,
        })
        .collect())
}

/// Returns the card files of a network, none when its cards directory does not exist.
///
/// # Errors
///
/// Fails when the directory exists and cannot be listed or entered, or a directory on the way to it cannot be entered.
pub fn card_files_of(
    filesystem: &(impl CardRegistryReader + ?Sized),
    directories: &KeptDirectories,
    network: &Handle,
) -> io::Result<Vec<PathBuf>> {
    files_of_cards(filesystem, directories, network, CARD_EXTENSION)
}

/// Returns the key files of a network that stand without a card file, usable or not, in path order, none when its cards directory does not exist.
///
/// # Errors
///
/// Fails when the directory exists and cannot be listed or entered, or a directory on the way to it cannot be entered.
pub fn key_files_without_a_card_of(
    filesystem: &(impl CardRegistryReader + ?Sized),
    directories: &KeptDirectories,
    network: &Handle,
) -> io::Result<Vec<PathBuf>> {
    let card_files = card_files_of(filesystem, directories, network)?;
    let mut alone = files_of_cards(filesystem, directories, network, KEY_EXTENSION)?;
    alone.retain(|key_file| !card_files.contains(&key_file.with_extension(CARD_EXTENSION)));
    alone.sort();
    Ok(alone)
}

/// Returns the files of a network's cards directory that have the extension, none when the directory does not exist.
fn files_of_cards(
    filesystem: &(impl CardRegistryReader + ?Sized),
    directories: &KeptDirectories,
    network: &Handle,
    wanted: &str,
) -> io::Result<Vec<PathBuf>> {
    let cards_directory = directories.cards_directory(network);
    let entries = match filesystem.read_directory(&cards_directory) {
        Ok(entries) => entries,
        Err(source) if source.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => return Err(source),
    };
    filesystem.path_exists(&cards_directory.join(ITSELF_FROM_INSIDE))?;
    Ok(entries
        .into_iter()
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == wanted)
        })
        .collect())
}

/// Parses the card text and judges it usable on the network, returning its public key beside it, or naming the card file when it is not.
///
/// # Errors
///
/// Fails when the text is not a valid card or the card is not usable on the network.
pub fn judge_card_text(
    text: &str,
    card_file: &Path,
    network: &Handle,
) -> Result<(Card, PublicKey), CardFailure> {
    let card = Card::from_str(text).map_err(|reason| CardFailure::CardInvalid {
        path: card_file.to_owned(),
        reason,
    })?;
    let public_key =
        card.check_usable_on(network.as_str())
            .map_err(|reason| CardFailure::CardUnusable {
                path: card_file.to_owned(),
                reason,
            })?;
    Ok((card, public_key))
}

/// A card file read and judged usable on the network, with the name it is stored under.
pub struct ReadCard {
    pub name: Handle,
    pub card: Card,
    pub public_key: PublicKey,
}

/// Reads one card file and judges its name, its text and its use on the network, naming the file when one is refused.
///
/// # Errors
///
/// Fails when the name is no card's, the file cannot be read, or the text is not a valid card or not usable on the network.
pub fn read_card_file(
    filesystem: &impl CardRegistryReader,
    card_file: &Path,
    network: &Handle,
) -> Result<ReadCard, CardFailure> {
    let name = card_name_of(card_file).map_err(|source| CardFailure::CardNameRefused {
        path: card_file.to_owned(),
        source,
    })?;
    let text = filesystem
        .read_text(card_file)
        .map_err(|source| CardFailure::Unreadable {
            path: card_file.to_owned(),
            source,
        })?;
    let (card, public_key) = judge_card_text(&text, card_file, network)?;
    Ok(ReadCard {
        name,
        card,
        public_key,
    })
}

/// Returns the card name and the listing line of one card file.
fn describe_card_file(
    filesystem: &impl CardRegistryReader,
    card_file: &Path,
    network: &Handle,
) -> Result<(String, String), CardFailure> {
    let ReadCard { name, card, .. } = read_card_file(filesystem, card_file, network)?;
    let line = tab_separated_line(&[name.as_str(), card.public_key()]);
    Ok((name.as_str().to_owned(), line))
}

/// Reads the card name a card file is stored under.
///
/// # Errors
///
/// Fails when the file stem is not a handle.
pub fn card_name_of(card_file: &Path) -> Result<Handle, HandleError> {
    card_file
        .file_stem()
        .and_then(|stem| stem.to_str())
        .ok_or(HandleError::NotAHandle)
        .and_then(Handle::from_str)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    use estafette_trace::Variable;

    use super::*;
    use crate::kept_directories::{EVERY_BASE_NEEDED, KeeperFilesystem};
    use crate::scratch_directory::scratch_directory;
    use estafette::keys::render_public_key;

    const NETWORK: &str = "acme";
    /// More bytes than `create` reads of a key file in search of a key.
    const MORE_THAN_A_KEY_FILE_IS_READ: usize = 5000;
    const KEY_AMONG_OTHER_BYTES: &str = "the card's key file holds 64 or more hexadecimal characters, but not a key's 64 alone: leave in it the 64 characters of its key and nothing else, with at most one newline after them";
    const KEY_FILE_TOO_LONG: &str = "the card's key file is 4096 bytes long or longer, too long to be a key: leave in it the 64 characters of its key and nothing else, with at most one newline after them";

    /// What a creation said: the public key as `create` prints it, or why it was refused.
    struct Outcome {
        stdout: String,
        stderr: String,
    }

    fn environment_under(
        root: &Path,
        cards_dir: Option<&Path>,
    ) -> impl Fn(Variable) -> Option<OsString> {
        let root = root.to_owned();
        let cards_dir = cards_dir.map(|path| path.as_os_str().to_owned());
        move |variable: Variable| match variable.name() {
            "XDG_CONFIG_HOME" => Some(root.join("config").into_os_string()),
            "XDG_DATA_HOME" => Some(root.join("data").into_os_string()),
            "XDG_RUNTIME_DIR" => Some(root.join("runtime").into_os_string()),
            "ESTAFETTE_CARDS_DIR" => cards_dir.clone(),
            _ => None,
        }
    }

    fn directories_under(
        environment: impl Fn(Variable) -> Option<OsString>,
        filesystem: &impl KeeperFilesystem,
    ) -> KeptDirectories {
        KeptDirectories::establish_where_writable(environment, filesystem, EVERY_BASE_NEEDED)
            .unwrap()
    }

    fn create_in(directories: &KeptDirectories, name: &str, seed_byte: u8) -> Outcome {
        let created = create_card_in_registry(
            directories,
            &OperatingSystemFilesystem::of_this_process().unwrap(),
            &NETWORK.parse().unwrap(),
            &name.parse().unwrap(),
            |seed| seed.fill(seed_byte),
        );
        match created {
            Ok(public_key) => Outcome {
                stdout: format!("{}\n", render_public_key(&public_key)),
                stderr: String::new(),
            },
            Err(refusal) => Outcome {
                stdout: String::new(),
                stderr: format!("{refusal}\n"),
            },
        }
    }

    fn create(root: &Path, name: &str, seed_byte: u8) -> Outcome {
        let filesystem = OperatingSystemFilesystem::of_this_process().unwrap();
        create_in(
            &directories_under(environment_under(root, None), &filesystem),
            name,
            seed_byte,
        )
    }

    fn list(root: &Path) -> Listing {
        let filesystem = OperatingSystemFilesystem::of_this_process().unwrap();
        let directories = directories_under(environment_under(root, None), &filesystem);
        listing(&filesystem, &directories, &NETWORK.parse().unwrap()).unwrap()
    }

    fn public_key_of(seed_byte: u8) -> String {
        render_public_key(&iroh::SecretKey::from_bytes(&[seed_byte; SEED_BYTES]).public())
    }

    struct CannedRegistry {
        card_file: PathBuf,
        card_text: String,
    }

    impl DirectoryFilesystem for CannedRegistry {
        fn create_private_directory(&self, _path: &Path) -> io::Result<()> {
            Ok(())
        }

        fn user_id(&self) -> u32 {
            0
        }
    }

    impl KeeperFilesystem for CannedRegistry {
        fn whole_path(&self, path: &Path) -> io::Result<PathBuf> {
            Ok(path.to_path_buf())
        }
    }

    impl FileTextReader for CannedRegistry {
        fn read_text(&self, path: &Path) -> io::Result<String> {
            if path == self.card_file {
                Ok(self.card_text.clone())
            } else {
                Err(io::ErrorKind::NotFound.into())
            }
        }

        fn path_exists(&self, path: &Path) -> io::Result<bool> {
            Ok(path == self.card_file)
        }
    }

    impl CardRegistryReader for CannedRegistry {
        fn read_directory(&self, path: &Path) -> io::Result<Vec<PathBuf>> {
            if Some(path) == self.card_file.parent() {
                Ok(vec![self.card_file.clone()])
            } else {
                Err(io::ErrorKind::NotFound.into())
            }
        }
    }

    #[test]
    fn create_card_then_list_cards_shows_the_name_and_public_key_of_five_tools_decision_19() {
        let root = scratch_directory("cards", "create_then_list");
        let created = create(&root, "ana-card", 7);
        assert_eq!(created.stdout, format!("{}\n", public_key_of(7)));
        assert_eq!(created.stderr, "");

        let listed = list(&root);
        assert_eq!(listed.lines, format!("ana-card\t{}\n", public_key_of(7)));
        assert_eq!(listed.passed_over, "");
    }

    #[test]
    fn create_card_twice_refuses_and_keeps_the_first_card_of_spec_3_5() {
        let root = scratch_directory("cards", "create_twice");
        create(&root, "ana-card", 7);

        let second = create(&root, "ana-card", 9);
        assert_eq!(second.stdout, "");
        assert_eq!(
            second.stderr,
            format!(
                "{} already exists and was left as it is\n",
                cards_file(&root, "ana-card.yaml").display()
            )
        );

        let listed = list(&root);
        assert_eq!(listed.lines, format!("ana-card\t{}\n", public_key_of(7)));
    }

    /// A file of the network's cards directory beneath a scratch root.
    fn cards_file(root: &Path, file_name: &str) -> PathBuf {
        root.join("data/estafette/cards")
            .join(NETWORK)
            .join(file_name)
    }

    /// The key file of `ana-card` with no card beside it, as a creation killed between the two leaves them.
    fn key_left_without_its_card(root: &Path, seed_byte: u8) -> io::Result<PathBuf> {
        create(root, "ana-card", seed_byte);
        fs::rename(
            cards_file(root, "ana-card.yaml"),
            root.join("card-never-written"),
        )?;
        Ok(cards_file(root, "ana-card.key"))
    }

    #[test]
    fn create_card_writes_the_card_of_a_key_that_stands_alone_and_leaves_the_key_of_session_handed_decision_19()
     {
        let root = scratch_directory("cards", "key_alone");
        let key = key_left_without_its_card(&root, 7).unwrap();
        let left = (fs::read(&key).unwrap(), fs::metadata(&key).unwrap().ino());

        let completed = create(&root, "ana-card", 9);

        assert_eq!(completed.stderr, "");
        assert_eq!(completed.stdout, format!("{}\n", public_key_of(7)));
        assert_eq!(
            list(&root).lines,
            format!("ana-card\t{}\n", public_key_of(7))
        );
        assert!(
            (fs::read(&key).unwrap(), fs::metadata(&key).unwrap().ino()) == left,
            "the key that stood was replaced"
        );
    }

    #[test]
    fn create_card_replaces_a_key_file_that_holds_no_key_of_session_handed_decision_19() {
        let half_a_key = "7".repeat(31);
        let no_key = "g".repeat(64);
        for (case, left) in ["", &half_a_key, &no_key].into_iter().enumerate() {
            let root = scratch_directory("cards", &format!("no_key_{case}"));
            let key = key_left_without_its_card(&root, 7).unwrap();
            fs::write(&key, left).unwrap();

            let made = create(&root, "ana-card", 9);

            assert_eq!(made.stderr, "", "{left:?}");
            assert_eq!(made.stdout, format!("{}\n", public_key_of(9)), "{left:?}");
            assert_eq!(
                fs::read_to_string(&key).unwrap(),
                format!("{}\n", "09".repeat(SEED_BYTES)),
                "{left:?}"
            );
            assert_eq!(
                list(&root).lines,
                format!("ana-card\t{}\n", public_key_of(9)),
                "{left:?}"
            );
        }
    }

    #[test]
    fn create_card_refuses_a_key_others_may_read_naming_it_and_leaves_its_mode_of_session_handed_decision_19()
     {
        for mode in [0o644, 0o640, 0o400] {
            let root = scratch_directory("cards", &format!("loose_key_{mode:o}"));
            let key = key_left_without_its_card(&root, 7).unwrap();
            let left = fs::read(&key).unwrap();
            fs::set_permissions(&key, fs::Permissions::from_mode(mode)).unwrap();

            let refused = create(&root, "ana-card", 9);

            assert_eq!(refused.stdout, "");
            assert_eq!(
                refused.stderr,
                format!(
                    "cannot use the key file {}, which stands without its card: the card's key file has permissions {mode:04o}; only 0600 is accepted: run `chmod 600 '{}'`\n",
                    key.display(),
                    key.display()
                )
            );
            assert!(fs::read(&key).unwrap() == left, "the key was replaced");
            assert_eq!(
                fs::metadata(&key).unwrap().permissions().mode() & 0o777,
                mode
            );
            assert!(!cards_file(&root, "ana-card.yaml").exists());
        }
    }

    #[test]
    fn create_card_names_once_a_directory_that_stands_at_the_key_files_name() {
        let root = scratch_directory("cards", "directory_at_the_key");
        let key = key_left_without_its_card(&root, 7).unwrap();
        fs::rename(&key, key.with_extension("set-aside")).unwrap();
        fs::create_dir(&key).unwrap();

        let refused = create(&root, "ana-card", 9);

        assert_eq!(
            refused.stderr,
            format!(
                "cannot use the key file {}, which stands without its card: the card's key file is not a regular file\n",
                key.display()
            )
        );
    }

    #[test]
    fn create_card_keeps_a_file_whose_whole_key_other_bytes_surround_and_names_it_of_session_handed_decision_19()
     {
        let whole_key = "07".repeat(SEED_BYTES);
        let (first_line, second_line) = whole_key.split_at(SEED_BYTES);
        let marked_utf_16: Vec<u8> = format!("\u{feff}{whole_key}\r\n")
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let cases = [
            (
                format!("{whole_key}\r\n").into_bytes(),
                KEY_AMONG_OTHER_BYTES,
            ),
            (
                format!("{whole_key}\n\n").into_bytes(),
                KEY_AMONG_OTHER_BYTES,
            ),
            (
                format!("\n{whole_key}\n").into_bytes(),
                KEY_AMONG_OTHER_BYTES,
            ),
            (
                format!("{whole_key} the key of ana, moved here by hand\n").into_bytes(),
                KEY_AMONG_OTHER_BYTES,
            ),
            (
                format!("\n\n\n{whole_key}\n").into_bytes(),
                KEY_AMONG_OTHER_BYTES,
            ),
            (
                format!("\u{feff}{whole_key}\n").into_bytes(),
                KEY_AMONG_OTHER_BYTES,
            ),
            (
                format!("seed: {whole_key}\n").into_bytes(),
                KEY_AMONG_OTHER_BYTES,
            ),
            (
                format!("\"{whole_key}\"\n").into_bytes(),
                KEY_AMONG_OTHER_BYTES,
            ),
            (format!("{whole_key}00").into_bytes(), KEY_AMONG_OTHER_BYTES),
            (marked_utf_16, KEY_AMONG_OTHER_BYTES),
            (
                format!("{first_line}\n{second_line}\n").into_bytes(),
                KEY_AMONG_OTHER_BYTES,
            ),
            (
                format!("{}{whole_key}\n", " ".repeat(MORE_THAN_A_KEY_FILE_IS_READ)).into_bytes(),
                KEY_FILE_TOO_LONG,
            ),
        ];
        let mut told_otherwise = Vec::new();
        for (case, (left, cause)) in cases.into_iter().enumerate() {
            let root = scratch_directory("cards", &format!("noisy_key_{case}"));
            let key = key_left_without_its_card(&root, 7).unwrap();
            fs::write(&key, &left).unwrap();

            let refused = create(&root, "ana-card", 9);

            let expected = format!(
                "cannot use the key file {}, which stands without its card: {cause}\n",
                key.display()
            );
            let is_kept = fs::read(&key).unwrap() == left;
            if refused.stderr != expected || !is_kept {
                told_otherwise.push((case, is_kept, refused.stderr));
            }
        }
        assert!(
            told_otherwise.is_empty(),
            "(case, the file is kept, what was told): {told_otherwise:#?}"
        );
    }

    #[test]
    fn list_cards_honors_the_cards_dir_variable_of_spec_3_3() {
        let root = scratch_directory("cards", "variable_override");
        let from_variable = root.join("from-variable");
        let environment = environment_under(&root, Some(&from_variable));
        let filesystem = OperatingSystemFilesystem::of_this_process().unwrap();
        let directories = directories_under(environment, &filesystem);
        let created = create_in(&directories, "ana-card", 7);
        assert_eq!(created.stderr, "");
        assert!(from_variable.join(NETWORK).join("ana-card.yaml").is_file());

        let listed = listing(&filesystem, &directories, &NETWORK.parse().unwrap()).unwrap();
        assert_eq!(listed.lines, format!("ana-card\t{}\n", public_key_of(7)));
    }

    #[test]
    fn create_card_allows_the_reserved_operator_name_of_spec_3_13() {
        let root = scratch_directory("cards", "operator_card");
        let created = create(&root, "operator", 3);
        assert_eq!(created.stderr, "");
        assert_eq!(
            list(&root).lines,
            format!("operator\t{}\n", public_key_of(3))
        );
    }

    #[test]
    fn list_cards_prints_one_line_per_card_in_card_name_order() {
        let root = scratch_directory("cards", "list_order");
        for (index, name) in ["zed", "ana", "mid"].into_iter().enumerate() {
            let seed_byte = u8::try_from(index + 10).unwrap();
            assert_eq!(create(&root, name, seed_byte).stderr, "");
        }
        assert_eq!(
            list(&root).lines,
            format!(
                "ana\t{}\nmid\t{}\nzed\t{}\n",
                public_key_of(11),
                public_key_of(12),
                public_key_of(10)
            )
        );
    }

    /// What the listing says of a directory whose one card file is `ana.yaml` with the text.
    fn list_canned_card(card_text: String) -> Listing {
        let root = PathBuf::from("/nowhere-on-disk");
        let registry = CannedRegistry {
            card_file: root
                .join("data/estafette/cards")
                .join(NETWORK)
                .join("ana.yaml"),
            card_text,
        };
        let directories = directories_under(environment_under(&root, None), &registry);
        listing(&registry, &directories, &NETWORK.parse().unwrap()).unwrap()
    }

    #[test]
    fn five_tools_decision_19_list_cards_refuses_no_card_for_the_handle_its_file_holds_or_lacks() {
        for handle_line in ["handle: Not A Name\n", "handle: other\n", ""] {
            let listed =
                list_canned_card(format!("{handle_line}public_key: {}\n", public_key_of(21)));

            assert_eq!(listed.passed_over, "", "{handle_line}");
            assert_eq!(
                listed.lines,
                format!("ana\t{}\n", public_key_of(21)),
                "{handle_line}"
            );
        }
    }
}
