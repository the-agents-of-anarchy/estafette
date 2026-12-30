use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;

use clap::builder::{PathBufValueParser, TypedValueParser};
use clap::{Args, Subcommand};
use estafette_private_entry::{
    ITSELF_FROM_INSIDE, OWNER_ONLY_FILE_MODE, is_directory_open_beyond_its_owner,
    is_unsafe_directory,
};
use estafette_trace::{Variable, require_path_without_a_secret_line};
use iroh::PublicKey;

use crate::card::{Card, CardInvalid, CardUnusable};
use crate::cli::lines::tab_separated_line;
use crate::dirs::{
    CARD_EXTENSION, CARDS_DIRECTORY_FLAG, CARDS_DIRECTORY_VARIABLE, CARDS_SUBDIRECTORY,
    CardsDirectoryOverride, Directories, DirectoriesError, DirectoryFilesystem, FileTextReader,
    KEY_EXTENSION, OperatingSystemFilesystem, option_naming_the_cards_directory,
};
use crate::errors::CardsKeptAway;
use crate::event::ExitStatus;
use crate::handle::{Handle, HandleError};
use crate::keys::{generate_secret_key, render_public_key};
use crate::program::{Program, ToldByAProgram};
use crate::session_keys::HandedKey;
use crate::sidecar::{
    CARD_FILE_MODE, CreationError, InvalidSidecar, SEED_BYTES, SIDECAR_READ_LIMIT_BYTES,
    SidecarError, create_card,
};

const CREATE_CARD_ABOUT: &str =
    "Create the card and key file of a name, which a session passes to join";
const LIST_CARDS_ABOUT: &str = "List the cards of a network";
const MAKE_KEY_ABOUT: &str = "Print a new key for ESTAFETTE_KEY; whoever has it is that member";
/// What the help says of the name of a network that is here.
pub(super) const NETWORK_HELP: &str =
    "The network's name, `local` unless you made or joined another";

/// Names where the cards directory of a network comes from, for the help texts.
fn cards_directory_description() -> String {
    format!(
        "{CARDS_DIRECTORY_FLAG} or {CARDS_DIRECTORY_VARIABLE} followed by the network name, else the data directory's {CARDS_SUBDIRECTORY}/<network>"
    )
}

/// The long help of the create-card command.
fn create_card_long_about() -> String {
    let cards_directory = cards_directory_description();
    format!(
        "Create the card of a name, which is a member's only one: a session passes it to `join`. Its key is fresh unless its key file already stands.\n\nReads: the cards directory of the network, which is {cards_directory}, and the key file of that name in it; nothing of the network configuration.\nProduces: the configuration, data and runtime directories of this program, readable by you alone, when missing; the card file <name>.{CARD_EXTENSION} with mode {CARD_FILE_MODE:04o} and the key file <name>.{KEY_EXTENSION}, readable by you alone, in that directory, created when missing; a key file of that name whose card is missing is kept and given its card, and one that holds no key is replaced; the card's public key, as lowercase hexadecimal, on stdout.\nRefuses: a network or a name that breaks this rule: {}; a second name; a card of that name that already exists, never overwriting it; a key file whose card is missing and that is no regular file, cannot be read, has another mode than {OWNER_ONLY_FILE_MODE:04o}, holds 64 or more hexadecimal characters that are not a key alone, or is {SIDECAR_READ_LIMIT_BYTES} bytes long or longer, leaving it as it is.",
        HandleError::NotAHandle
    )
}

/// The long help of the make-key command.
fn make_key_long_about() -> String {
    format!(
        "{MAKE_KEY_ABOUT}.\nThe key is one line on standard output, {}; no file is read or written.",
        HandedKey::text_in_words()
    )
}

/// The long help of the list-cards command.
fn list_cards_long_about() -> String {
    let cards_directory = cards_directory_description();
    format!(
        "List the cards of a network, one line each.\n\nReads: every .{CARD_EXTENSION} file in the cards directory of the network, which is {cards_directory}; nothing of the network configuration.\nProduces: the configuration, data and runtime directories of this program, readable by you alone, when missing; one line per card on stdout, in card name order: the name and the public key, separated by a tab; nothing more when the cards directory does not exist.\nRefuses: a network or a card file name that breaks this rule: {}; a card file whose content is not a valid card; a directory that cannot be read.",
        HandleError::NotAHandle
    )
}

/// Reads the cards directory of the command line, refusing a line with a secret in it.
fn cards_directory_parser() -> impl TypedValueParser<Value = PathBuf> {
    PathBufValueParser::new().try_map(|path| {
        require_path_without_a_secret_line(CARDS_DIRECTORY_FLAG, &path.to_string_lossy())
            .map(|()| path)
    })
}

/// The flag that names the cards directory in place of the default one.
#[derive(Debug, Clone, Default, Args)]
pub struct CardsDirectoryArg {
    /// The cards directory, replacing the default one
    #[arg(long, value_parser = cards_directory_parser())]
    pub cards_dir: Option<PathBuf>,
}

/// The network a command works on and the optional cards directory that replaces the default one.
#[derive(Debug, Clone, Args)]
pub struct RegistryArgs {
    #[arg(help = NETWORK_HELP)]
    pub network: Handle,
    #[command(flatten)]
    pub cards_directory: CardsDirectoryArg,
}

/// The commands that make and list cards and keys.
#[derive(Debug, Subcommand)]
pub enum CardCommand {
    #[command(about = CREATE_CARD_ABOUT, long_about = create_card_long_about())]
    CreateCard {
        #[command(flatten)]
        registry: RegistryArgs,
        /// The member's one name, which a session joins under
        name: Handle,
        /// A second name, which is refused, since a member has one
        #[arg(hide = true)]
        second_name: Option<String>,
    },
    #[command(about = MAKE_KEY_ABOUT, long_about = make_key_long_about())]
    MakeKey,
    #[command(about = LIST_CARDS_ABOUT, long_about = list_cards_long_about())]
    ListCards {
        #[command(flatten)]
        registry: RegistryArgs,
    },
}

/// Why a card command failed, printed as its message alone.
#[derive(Debug)]
pub(crate) enum CardFailure {
    Directories(DirectoriesError),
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
    OutputUnwritable(io::Error),
    SecondName {
        call: String,
    },
}

impl CardFailure {
    /// The directory whose disk or modes keep a card from being made, with what the system said of it, none where a directory that stands was refused as not private to the user, or where the failure is of no directory.
    pub(crate) fn directory_that_takes_no_card(&self) -> Option<(&Path, &io::Error)> {
        match self {
            Self::CardsDirectoryUncreatable { path, source } if !is_unsafe_directory(source) => {
                Some((path, source))
            }
            Self::CardUnwritable { directory, source } => Some((directory, source)),
            Self::CardsDirectoryUncreatable { .. }
            | Self::Directories(_)
            | Self::Sidecar(_)
            | Self::Unreadable { .. }
            | Self::CardNameRefused { .. }
            | Self::CardInvalid { .. }
            | Self::CardUnusable { .. }
            | Self::OutputUnwritable(_)
            | Self::SecondName { .. } => None,
        }
    }

    /// The cards kept away by this failure to make one, none where no directory's disk or modes are at fault.
    pub(crate) fn kept_away(
        &self,
        program: Program,
        directories: &Directories,
        filesystem: &(impl FileTextReader + ?Sized),
    ) -> Option<CardsKeptAway> {
        let (directory, source) = self.directory_that_takes_no_card()?;
        Some(CardsKeptAway::of(
            self.told_by(program).to_string(),
            directory,
            source,
            directories,
            filesystem,
        ))
    }

    /// The refusal to make a card, with the act that ends it where a directory's disk or modes are at fault.
    pub(crate) fn with_its_act(
        &self,
        program: Program,
        directories: &Directories,
        filesystem: &(impl FileTextReader + ?Sized),
    ) -> String {
        self.kept_away(program, directories, filesystem)
            .map_or_else(
                || self.told_by(program).to_string(),
                |kept_away| kept_away.to_string(),
            )
    }

    /// Whether the failure names the `chmod` that ends it.
    pub(crate) fn names_a_chmod(&self) -> bool {
        matches!(self, Self::CardsDirectoryUncreatable { source, .. } if is_directory_open_beyond_its_owner(source))
    }
}

impl ToldByAProgram for CardFailure {
    fn tell(&self, program: Program, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Directories(error) => write!(formatter, "{error}"),
            Self::Sidecar(error) => error.tell(program, formatter),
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
            Self::OutputUnwritable(source) => {
                write!(formatter, "cannot write the result: {source}")
            }
            Self::SecondName { call } => {
                write!(
                    formatter,
                    "a member has one name, so give it once: `{call}`"
                )
            }
        }
    }
}

impl CardFailure {
    /// Whether the card was refused because one of its name, or that one's key file, exists.
    pub(crate) const fn is_of_an_existing_card(&self) -> bool {
        matches!(self, Self::Sidecar(CreationError::AlreadyExists { .. }))
    }

    /// Whether the card was refused because another holder keeps the lock of the key file that stands without it.
    pub(crate) const fn is_of_a_held_key(&self) -> bool {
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

impl CardCommandError {
    /// How a process ends that this stops: as a usage error when the command line is at fault.
    #[must_use]
    pub const fn exit_status(&self) -> ExitStatus {
        match self.0 {
            CardFailure::SecondName { .. } => ExitStatus::UsageError,
            CardFailure::Directories(_)
            | CardFailure::Sidecar(_)
            | CardFailure::CardsDirectoryUncreatable { .. }
            | CardFailure::CardUnwritable { .. }
            | CardFailure::Unreadable { .. }
            | CardFailure::CardNameRefused { .. }
            | CardFailure::CardInvalid { .. }
            | CardFailure::CardUnusable { .. }
            | CardFailure::OutputUnwritable(_) => ExitStatus::Failure,
        }
    }
}

impl ToldByAProgram for CardCommandError {
    fn tell(&self, program: Program, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.tell(program, formatter)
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

/// Runs a card command, writing the result to `stdout`.
///
/// # Errors
///
/// Returns [`CardCommandError`] naming what the operator must change.
pub fn run(
    command: CardCommand,
    environment: impl Fn(Variable) -> Option<OsString>,
    filesystem: &(impl DirectoryFilesystem + CardRegistryReader),
    fill_seed: impl FnOnce(&mut [u8; SEED_BYTES]),
    stdout: &mut impl Write,
) -> Result<(), CardCommandError> {
    execute(command, environment, filesystem, fill_seed, stdout).map_err(CardCommandError)
}

/// Runs a card command, failing with the crate-private failure that `run` wraps.
fn execute(
    command: CardCommand,
    environment: impl Fn(Variable) -> Option<OsString>,
    filesystem: &(impl DirectoryFilesystem + CardRegistryReader),
    fill_seed: impl FnOnce(&mut [u8; SEED_BYTES]),
    stdout: &mut impl Write,
) -> Result<(), CardFailure> {
    let result = match command {
        CardCommand::CreateCard {
            registry,
            name,
            second_name,
        } => {
            refuse_a_second_name(second_name.as_deref(), &registry, &name)?;
            let directories =
                establish_directories(environment, filesystem, registry.cards_directory.cards_dir)?;
            let public_key = create_card_in_registry(
                &directories,
                filesystem,
                &registry.network,
                &name,
                fill_seed,
            )?;
            tab_separated_line(&[&render_public_key(&public_key)])
        }
        CardCommand::MakeKey => {
            tab_separated_line(&[&HandedKey::of(generate_secret_key(fill_seed)).text()])
        }
        CardCommand::ListCards { registry } => {
            let directories =
                establish_directories(environment, filesystem, registry.cards_directory.cards_dir)?;
            list_registry_cards(filesystem, &directories, &registry.network)?
        }
    };
    stdout
        .write_all(result.as_bytes())
        .map_err(CardFailure::OutputUnwritable)
}

/// Refuses a second name, showing the call that makes the card under the first.
fn refuse_a_second_name(
    second_name: Option<&str>,
    registry: &RegistryArgs,
    name: &Handle,
) -> Result<(), CardFailure> {
    second_name.map_or(Ok(()), |_| {
        let cards_directory = registry.cards_directory.cards_dir.as_deref();
        Err(CardFailure::SecondName {
            call: create_card_call(
                &registry.network,
                name,
                &cards_directory.map_or_else(String::new, option_naming_the_cards_directory),
            ),
        })
    })
}

/// The command that makes the name's card in the network, followed by the option that names its cards directory.
fn create_card_call(network: &Handle, name: &Handle, cards_directory_option: &str) -> String {
    format!(
        "{} create-card {} {}{cards_directory_option}",
        Program::Estafette,
        network.as_str(),
        name.as_str()
    )
}

/// The command of the program that makes the name's card in the network, or completes it, in the cards directory of this run.
pub(super) fn card_making_command(
    program: Program,
    directories: &Directories,
    network: &Handle,
    name: &Handle,
) -> String {
    match program {
        Program::Estafette => {
            create_card_call(network, name, &directories.cards_directory_option())
        }
        Program::Keeper => format!(
            "{}{program} create {}",
            directories.settings_for_the_keeper(network),
            name.as_str()
        ),
    }
}

/// Establishes the directories of this program, offering the cards directory override.
fn establish_directories(
    environment: impl Fn(Variable) -> Option<OsString>,
    filesystem: &impl DirectoryFilesystem,
    cards_dir: Option<PathBuf>,
) -> Result<Directories, CardFailure> {
    Directories::establish(
        environment,
        filesystem,
        CardsDirectoryOverride::Offered(cards_dir),
    )
    .map_err(CardFailure::Directories)
}

/// Fills the seed of a new key from a secure random source.
pub type SeedSource = Arc<dyn Fn(&mut [u8; SEED_BYTES]) + Send + Sync>;

/// What is wrong with the card's key file, which the caller names before it, with the act that ends it where this program knows one.
pub(super) fn key_file_refusal(
    program: Program,
    problem: &SidecarError,
    directories: &Directories,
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
        | SidecarError::Io(_) => return problem.with_its_act(program, &key_file),
        SidecarError::Invalid(InvalidSidecar::Missing) => format!("`{}`", card_file.display()),
        SidecarError::Invalid(
            InvalidSidecar::SeedNotThirtyTwoHexBytes | InvalidSidecar::PublicKeyDiffersFromCard,
        ) => format!("`{}` and `{}`", card_file.display(), key_file.display()),
    };
    format!(
        "{}: restore it from your backup, or move {files_in_the_way} to another place and make the card anew with `{}`, which the others then see as a new member",
        problem.told_by(program),
        card_making_command(program, directories, network, card)
    )
}

/// Creates the card in the network's cards directory for the key file that stands there without it, else for a key of a fresh seed, returning its public key.
///
/// # Errors
///
/// Fails when the cards directory cannot be created or the card cannot be written.
pub(crate) fn create_card_in_registry(
    directories: &Directories,
    filesystem: &(impl DirectoryFilesystem + ?Sized),
    network: &Handle,
    name: &Handle,
    fill_seed: impl FnOnce(&mut [u8; SEED_BYTES]),
) -> Result<PublicKey, CardFailure> {
    let place = CardPlace::of(
        directories,
        network,
        &directories.card_file(network, name),
        &directories.card_sidecar_file(network, name),
        Path::to_path_buf,
    );
    let seed = generate_secret_key(fill_seed).to_bytes();
    write_new_card(&place, filesystem, name, seed)
}

/// A directory a card needs, by the path a failure names, and where it is made, which is elsewhere in a trial alone.
pub(crate) struct NeededDirectory {
    pub(crate) named: PathBuf,
    pub(crate) made_at: PathBuf,
}

impl NeededDirectory {
    /// Makes the directory private to the user, or refuses one that stands and is not.
    ///
    /// # Errors
    ///
    /// Fails naming the needed directory when it cannot be created or is not private to the user.
    pub(crate) fn make(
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
    fn of(directories: &Directories, network: &Handle, made_at: impl Fn(&Path) -> PathBuf) -> Self {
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
pub(crate) fn make_cards_directory(
    directories: &Directories,
    filesystem: &(impl DirectoryFilesystem + ?Sized),
    network: &Handle,
) -> Result<PathBuf, CardFailure> {
    let needed = CardDirectories::of(directories, network, Path::to_path_buf);
    needed.make(filesystem)?;
    Ok(needed.cards.named)
}

/// Where a new card is written: the directories it needs, and its two files in the cards directory.
pub(crate) struct CardPlace {
    directories: CardDirectories,
    pub(crate) card_file: PathBuf,
    pub(crate) key_file: PathBuf,
}

impl CardPlace {
    /// The place of the two files in the cards directory of the network, each path made where the function says.
    pub(crate) fn of(
        directories: &Directories,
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
    pub(crate) const fn cards(&self) -> &NeededDirectory {
        &self.directories.cards
    }
}

/// Makes the directories of the place and writes the card there.
///
/// # Errors
///
/// Fails when a directory cannot be created or is not private to the user, or the card cannot be written.
pub(crate) fn write_new_card(
    place: &CardPlace,
    filesystem: &(impl DirectoryFilesystem + ?Sized),
    name: &Handle,
    seed: [u8; SEED_BYTES],
) -> Result<PublicKey, CardFailure> {
    place.directories.make(filesystem)?;
    create_card(&place.card_file, &place.key_file, name, seed).map_err(|failure| match failure {
        CreationError::Io(source) => CardFailure::CardUnwritable {
            directory: place.cards().named.clone(),
            source,
        },
        CreationError::AlreadyExists { .. } | CreationError::StandingKeyUnusable { .. } => {
            CardFailure::Sidecar(failure)
        }
    })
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
    program: Program,
    filesystem: &impl CardRegistryReader,
    directories: &Directories,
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
                fault.told_by(program),
                act_on_an_unusable_card(program, &fault, &file, filesystem, directories, network)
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
    program: Program,
    fault: &CardFailure,
    card_file: &Path,
    filesystem: &impl CardRegistryReader,
    directories: &Directories,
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
        card_making_command(program, directories, network, &name),
        if key_stands {
            "gives the key kept beside it a new card"
        } else {
            "makes a new member"
        }
    )
}

/// Returns one line per card of the network, in card name order.
fn list_registry_cards(
    filesystem: &impl CardRegistryReader,
    directories: &Directories,
    network: &Handle,
) -> Result<String, CardFailure> {
    let lines_by_card_name = described_cards(filesystem, directories, network)?
        .into_iter()
        .map(|card| card.description)
        .collect::<Result<BTreeMap<_, _>, _>>()?;
    Ok(lines_by_card_name.into_values().collect())
}

/// A card file with the name and the line of its card, or with what is wrong with it.
struct DescribedCard {
    file: PathBuf,
    description: Result<(String, String), CardFailure>,
}

/// Each card file of the network, described by itself.
fn described_cards(
    filesystem: &impl CardRegistryReader,
    directories: &Directories,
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
pub(crate) fn card_files_of(
    filesystem: &(impl CardRegistryReader + ?Sized),
    directories: &Directories,
    network: &Handle,
) -> io::Result<Vec<PathBuf>> {
    files_of_cards(filesystem, directories, network, CARD_EXTENSION)
}

/// Returns the key files of a network that stand without a card file, usable or not, in path order, none when its cards directory does not exist.
///
/// # Errors
///
/// Fails when the directory exists and cannot be listed or entered, or a directory on the way to it cannot be entered.
pub(crate) fn key_files_without_a_card_of(
    filesystem: &(impl CardRegistryReader + ?Sized),
    directories: &Directories,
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
    directories: &Directories,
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
pub(crate) fn judge_card_text(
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
pub(crate) struct ReadCard {
    pub(crate) name: Handle,
    pub(crate) card: Card,
    pub(crate) public_key: PublicKey,
}

/// Reads one card file and judges its name, its text and its use on the network, naming the file when one is refused.
///
/// # Errors
///
/// Fails when the name is no card's, the file cannot be read, or the text is not a valid card or not usable on the network.
pub(crate) fn read_card_file(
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
pub(crate) fn card_name_of(card_file: &Path) -> Result<Handle, HandleError> {
    card_file
        .file_stem()
        .and_then(|stem| stem.to_str())
        .ok_or(HandleError::NotAHandle)
        .and_then(Handle::from_str)
}
