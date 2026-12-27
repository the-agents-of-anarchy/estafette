//! The cards and keys of one network's members as this machine keeps them: a card file for each name, and beside it the key file whose lock a session holds.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use iroh::PublicKey;

use crate::card::{Card, PublicMapping};
use crate::cli::card_trial::trial_of_a_card;
use crate::cli::cards::{
    CardRegistryReader, SeedSource, card_files_of, card_name_of, create_card_in_registry,
};
use crate::clock::MonotonicTime;
use crate::dirs::{
    Directories, FileTextReader, OperatingSystemFilesystem, is_out_of_reach,
    tells_of_a_closed_directory,
};
use crate::errors::{CardsKeptAway, DoctorCommand, ErrorCode};
use crate::handle::Handle;
use crate::sidecar::{self, CardContents, HeldSidecar, SidecarError};

/// Where a session gets the key of a name, new or kept, and what the others are shown with it.
#[derive(Clone)]
pub struct CardFiles {
    directories: Directories,
    network: Handle,
    filesystem: OperatingSystemFilesystem,
    fill_seed: SeedSource,
}

/// A member's card as it is kept: its name, its key, and what the others are shown of the member.
pub(crate) struct MemberCard {
    pub(crate) name: Handle,
    pub(crate) public_key: PublicKey,
    pub(crate) public: PublicMapping,
}

impl CardFiles {
    /// The card files of the network in the directories, a new key made of a seed from the source.
    #[must_use]
    pub const fn new(
        directories: Directories,
        network: Handle,
        filesystem: OperatingSystemFilesystem,
        fill_seed: SeedSource,
    ) -> Self {
        Self {
            directories,
            network,
            filesystem,
            fill_seed,
        }
    }

    /// The command that checks the network and these files.
    #[must_use]
    pub fn doctor_command(&self) -> DoctorCommand {
        DoctorCommand::of(&self.network, &self.directories)
    }

    /// The key of every member kept here, as `registry_keys` reads them.
    ///
    /// # Errors
    /// `RegistryFailure` when the cards directory exists and cannot be read.
    pub fn keys_of_every_member(&self) -> Result<Vec<PublicKey>, RegistryFailure> {
        registry_keys(&self.directories, &self.network, &self.filesystem)
    }

    /// Makes the name's card, with the description as its own and a fresh key unless its key file already stands.
    pub(crate) fn make_card(
        &self,
        name: &Handle,
        description: Option<&str>,
    ) -> Result<(), ErrorCode> {
        create_card_in_registry(
            &self.directories,
            &self.filesystem,
            &self.network,
            CardContents { name, description },
            |seed| (self.fill_seed)(seed),
        )
        .map(|_public_key| ())
        .map_err(|refusal| ErrorCode::CardNotCreated {
            reason: if refusal.is_of_an_existing_card() {
                format!(
                    "{} has a card here already. If that is not you, choose another name; if it is, call join without new.",
                    name.as_str()
                )
            } else {
                refusal.with_its_act(&self.directories, &self.filesystem)
            },
        })
    }

    /// The card kept under the name, `name_unknown` when there is none or none can be reached and `card_invalid` when its file is unreadable or no card usable on the network.
    pub(crate) fn kept_card(&self, name: &Handle) -> Result<MemberCard, ErrorCode> {
        let card = self.read_card(name)?;
        let public_key = card
            .check_usable_on(self.network.as_str())
            .map_err(|_unusable| self.card_invalid())?;
        Ok(MemberCard {
            name: name.clone(),
            public_key,
            public: card.into_public(),
        })
    }

    /// Validates the card's key file and takes its lock within the lock retry window, pausing between tries on the clock.
    pub(crate) async fn hold_key(
        &self,
        card: &MemberCard,
        clock: &dyn MonotonicTime,
    ) -> Result<HeldSidecar, ErrorCode> {
        let key_file = self
            .directories
            .card_sidecar_file(&self.network, &card.name);
        sidecar::claim(&key_file, card.public_key.as_bytes(), clock)
            .await
            .map_err(|refusal| self.claim_refusal(&refusal))
    }

    /// The error code of a key file that could not be claimed: `name_in_use` for a lock still taken, `sidecar_invalid` for anything else.
    fn claim_refusal(&self, refusal: &SidecarError) -> ErrorCode {
        match refusal {
            SidecarError::CardHeld => ErrorCode::NameInUse,
            SidecarError::Invalid(_) | SidecarError::Io(_) => ErrorCode::SidecarInvalid {
                doctor: self.doctor_command(),
            },
        }
    }

    /// The card in the name's file, refused as `kept_card` says.
    fn read_card(&self, name: &Handle) -> Result<Card, ErrorCode> {
        let card_file = self.directories.card_file(&self.network, name);
        let text = self.filesystem.read_text(&card_file).map_err(|unread| {
            if unread.kind() == io::ErrorKind::NotFound {
                self.why_no_card_is_found(name)
            } else {
                self.why_the_cards_are_out_of_reach()
                    .unwrap_or_else(|| self.card_invalid())
            }
        })?;
        text.parse().map_err(|_invalid| self.card_invalid())
    }

    /// `card_invalid` for a card of the network.
    fn card_invalid(&self) -> ErrorCode {
        ErrorCode::CardInvalid {
            doctor: self.doctor_command(),
        }
    }

    /// What a session is told of a name without a card: which directory keeps cards from being read or made, or, where none does, that no card here has that name and which have one near it.
    fn why_no_card_is_found(&self, name: &Handle) -> ErrorCode {
        self.why_the_cards_are_out_of_reach()
            .or_else(|| self.why_the_disk_takes_no_card())
            .unwrap_or_else(|| ErrorCode::CardNameUnknown {
                name: name.clone(),
                near: self.names_near(name),
            })
    }

    /// The names of the cards here that are one slip away from the name, in their order.
    fn names_near(&self, name: &Handle) -> Vec<Handle> {
        let mut near: Vec<Handle> =
            card_files_in(&self.directories, &self.network, &self.filesystem)
                .unwrap_or_default()
                .iter()
                .filter_map(|path| card_name_of(path).ok())
                .filter(|card| card.is_one_slip_from(name))
                .collect();
        near.sort_by(|first, second| first.as_str().cmp(second.as_str()));
        near
    }

    /// The closed directory that keeps the cards from being read, none where they can be read or fail to for another cause.
    fn why_the_cards_are_out_of_reach(&self) -> Option<ErrorCode> {
        card_files_in(&self.directories, &self.network, &self.filesystem)
            .err()
            .filter(RegistryFailure::is_of_a_closed_directory)
            .map(|closed| {
                ErrorCode::CardsOutOfReach(CardsKeptAway::of(
                    closed.to_string(),
                    &closed.path,
                    &closed.source,
                    &self.directories,
                    &self.filesystem,
                ))
            })
    }

    /// The directory that keeps a card from being made, none where one can be made or none is tried, or where the directory is refused as one not private to the user.
    fn why_the_disk_takes_no_card(&self) -> Option<ErrorCode> {
        trial_of_a_card(&self.directories, &self.filesystem, &self.network, |seed| {
            (self.fill_seed)(seed);
        })?
        .err()
        .and_then(|failure| failure.kept_away(&self.directories, &self.filesystem))
        .map(ErrorCode::CardsOutOfReach)
    }
}

/// Why the cards directory of the network could not be read.
#[derive(Debug)]
pub struct RegistryFailure {
    path: PathBuf,
    source: io::Error,
}

impl RegistryFailure {
    /// The failed read of the network's cards directory.
    fn of(directories: &Directories, network: &Handle, source: io::Error) -> Self {
        Self {
            path: directories.cards_directory(network),
            source,
        }
    }

    /// Whether the user may not list or enter the cards directory or one on the way to it, where a session has no card to take.
    fn is_of_a_closed_directory(&self) -> bool {
        tells_of_a_closed_directory(&self.source)
    }
}

impl fmt::Display for RegistryFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "the card registry at {} could not be read: {}",
            self.path.display(),
            self.source
        )
    }
}

/// The card files of the network's registry, none when its directory does not exist, a failure when it cannot be read.
fn card_files_in(
    directories: &Directories,
    network: &Handle,
    registry: &(dyn CardRegistryReader + Send + Sync),
) -> Result<Vec<PathBuf>, RegistryFailure> {
    card_files_of(registry, directories, network)
        .map_err(|source| RegistryFailure::of(directories, network, source))
}

/// The key of every card of the network's registry whose name and text are valid, none where the user may not enter a directory on the way to them.
///
/// # Errors
/// `RegistryFailure` when the registry's directory exists and cannot be read.
pub fn registry_keys(
    directories: &Directories,
    network: &Handle,
    registry: &(dyn CardRegistryReader + Send + Sync),
) -> Result<Vec<PublicKey>, RegistryFailure> {
    let card_files = match card_files_in(directories, network, registry) {
        Err(_) if is_out_of_reach(&directories.cards_directory(network), registry) => Vec::new(),
        read => read?,
    };
    Ok(card_files
        .iter()
        .filter_map(|path| registry_key_at(registry, path, network.as_str()))
        .collect())
}

/// The public key of the card in the file, when the file's stem is a card name and its text is a card usable on the network.
fn registry_key_at(
    registry: &(dyn CardRegistryReader + Send + Sync),
    path: &Path,
    network: &str,
) -> Option<PublicKey> {
    card_name_of(path).ok()?;
    let card: Card = registry.read_text(path).ok()?.parse().ok()?;
    card.check_usable_on(network).ok()
}
