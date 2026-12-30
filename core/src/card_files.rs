//! The cards and keys of one network's members as this machine keeps them: a card file for each name, and beside it the key file whose lock a session holds.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use iroh::PublicKey;

use crate::card::{Card, PublicMapping};
use crate::cli::card_trial::trial_of_a_card;
use crate::cli::cards::{
    CardFailure, CardRegistryReader, SeedSource, card_files_of, card_name_of,
    create_card_in_registry, make_cards_directory,
};
use crate::clock::MonotonicTime;
use crate::dirs::{
    Directories, FileTextReader, OperatingSystemFilesystem, is_out_of_reach,
    tells_of_a_closed_directory,
};
use crate::errors::{CardsKeptAway, DoctorCommand, kept_from_a_member_message};
use crate::handle::Handle;
use crate::program::Program;
use crate::refused_join::{NameInUse, NoMember, RefusedJoin};
use crate::session_keys::KeySource;
use crate::sidecar::{self, HeldSidecar, SidecarError};

/// Where a session gets the key of a name, new or kept, and what the others are shown with it.
#[derive(Clone)]
pub struct CardFiles {
    told_by: Program,
    directories: Directories,
    network: Handle,
    filesystem: OperatingSystemFilesystem,
    fill_seed: SeedSource,
}

/// A member's card as it is kept: its key, and what the others are shown of the member.
pub struct MemberCard {
    pub public_key: PublicKey,
    pub(crate) public: PublicMapping,
}

impl CardFiles {
    /// The card files of the network in the directories, their refusals told by the program, a new key made of a seed from the source.
    #[must_use]
    pub const fn new(
        told_by: Program,
        directories: Directories,
        network: Handle,
        filesystem: OperatingSystemFilesystem,
        fill_seed: SeedSource,
    ) -> Self {
        Self {
            told_by,
            directories,
            network,
            filesystem,
            fill_seed,
        }
    }

    /// The command that checks the network and these files.
    fn doctor_command(&self) -> DoctorCommand {
        DoctorCommand::of(self.told_by, &self.network, &self.directories)
    }

    /// The key of every member kept here, as `registry_keys` reads them.
    ///
    /// # Errors
    /// `RegistryFailure` when the cards directory exists and cannot be read.
    pub fn keys_of_every_member(&self) -> Result<Vec<PublicKey>, RegistryFailure> {
        registry_keys(&self.directories, &self.network, &self.filesystem)
    }

    /// Makes the name's card, with a fresh key unless its key file already stands, and returns its public key.
    ///
    /// # Errors
    /// `NotMade` when a card of the name stands or none can be written; `WithoutAMember` when another holder keeps the lock of a key file that has to be replaced first.
    pub fn make_card(&self, name: &Handle) -> Result<PublicKey, RefusedJoin> {
        create_card_in_registry(
            &self.directories,
            &self.filesystem,
            &self.network,
            name,
            |seed| (self.fill_seed)(seed),
        )
        .map_err(|refusal| self.why_no_member_is_made(name, &refusal))
    }

    /// The refusal of a member that was not made: for one that is kept already, for a key that its holder lets go by itself, and for what a person has to end.
    fn why_no_member_is_made(&self, name: &Handle, refusal: &CardFailure) -> RefusedJoin {
        if refusal.is_of_a_held_key() {
            NameInUse::WithoutAMember { name: name.clone() }.into()
        } else if refusal.is_of_an_existing_card() {
            NoMember::NotMade {
                reason: format!(
                    "A member named {} is kept already. If that is you, call `join` without `new`; if not, choose another name.",
                    name.as_str()
                ),
            }
            .into()
        } else {
            self.not_made(name, refusal).into()
        }
    }

    /// Makes the directory of these cards where it is missing, for the member of the name, and returns it.
    ///
    /// # Errors
    /// `NotMade`, as `make_card` answers where no directory for the card can be made.
    pub fn directory_made(&self, name: &Handle) -> Result<PathBuf, NoMember> {
        make_cards_directory(&self.directories, &self.filesystem, &self.network)
            .map_err(|refusal| self.not_made(name, &refusal))
    }

    /// The refusal of a member that the disk does not take, with the act that ends that.
    fn not_made(&self, name: &Handle, refusal: &CardFailure) -> NoMember {
        NoMember::NotMade {
            reason: kept_from_a_member_message(
                name,
                &refusal.with_its_act(self.told_by, &self.directories, &self.filesystem),
            ),
        }
    }

    /// The card kept under the name, `name_unknown` when there is none or none can be reached and `card_invalid` when its file is unreadable or no card usable on the network.
    ///
    /// # Errors
    /// The refusal that `join` answers with.
    pub fn kept_card(&self, name: &Handle) -> Result<MemberCard, NoMember> {
        let card = self.read_card(name)?;
        let public_key = card
            .check_usable_on(self.network.as_str())
            .map_err(|_unusable| self.card_invalid())?;
        Ok(MemberCard {
            public_key,
            public: card.into_public(),
        })
    }

    /// Validates the key file of the name's card against the card's public key and takes its lock within the lock retry window, pausing between tries on the clock.
    ///
    /// # Errors
    /// `NameInUse::Here` when another holder keeps the lock past the window; `SidecarInvalid` for a key file that cannot be used.
    pub async fn hold_key(
        &self,
        name: &Handle,
        public_key: &PublicKey,
        clock: &dyn MonotonicTime,
    ) -> Result<HeldSidecar, RefusedJoin> {
        let key_file = self.directories.card_sidecar_file(&self.network, name);
        sidecar::claim(&key_file, public_key.as_bytes(), clock)
            .await
            .map_err(|refusal| self.claim_refusal(&refusal))
    }

    /// The refusal of a key file that could not be claimed: `name_in_use` for a lock still taken, `sidecar_invalid` for anything else.
    fn claim_refusal(&self, refusal: &SidecarError) -> RefusedJoin {
        match refusal {
            SidecarError::CardHeld => NameInUse::Here(KeySource::NotHanded).into(),
            SidecarError::Invalid(_) | SidecarError::Io(_) => NoMember::SidecarInvalid {
                doctor: self.doctor_command(),
            }
            .into(),
        }
    }

    /// The card in the name's file, refused as `kept_card` says.
    fn read_card(&self, name: &Handle) -> Result<Card, NoMember> {
        let card_file = self.directories.card_file(&self.network, name);
        let text = self.filesystem.read_text(&card_file).map_err(|unread| {
            if unread.kind() == io::ErrorKind::NotFound {
                self.why_no_card_is_found(name)
            } else {
                self.why_the_cards_are_out_of_reach(name)
                    .unwrap_or_else(|| self.card_invalid())
            }
        })?;
        text.parse().map_err(|_invalid| self.card_invalid())
    }

    /// `card_invalid` for a card of the network.
    fn card_invalid(&self) -> NoMember {
        NoMember::CardInvalid {
            doctor: self.doctor_command(),
        }
    }

    /// What a session is told of a name without a card: which directory keeps cards from being read or made, or, where none does, that no card here has that name and which have one near it.
    fn why_no_card_is_found(&self, name: &Handle) -> NoMember {
        self.why_the_cards_are_out_of_reach(name)
            .or_else(|| self.why_the_disk_takes_no_card(name))
            .unwrap_or_else(|| NoMember::NameUnknown {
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
    fn why_the_cards_are_out_of_reach(&self, name: &Handle) -> Option<NoMember> {
        card_files_in(&self.directories, &self.network, &self.filesystem)
            .err()
            .filter(RegistryFailure::is_of_a_closed_directory)
            .map(|closed| NoMember::CardsOutOfReach {
                name: name.clone(),
                kept_away: CardsKeptAway::of(
                    closed.to_string(),
                    &closed.path,
                    &closed.source,
                    &self.directories,
                    &self.filesystem,
                ),
            })
    }

    /// The directory that keeps a card of the name from being made, none where one can be made or none is tried, or where the directory is refused as one not private to the user.
    fn why_the_disk_takes_no_card(&self, name: &Handle) -> Option<NoMember> {
        trial_of_a_card(&self.directories, &self.filesystem, &self.network, |seed| {
            (self.fill_seed)(seed);
        })?
        .err()
        .and_then(|failure| failure.kept_away(self.told_by, &self.directories, &self.filesystem))
        .map(|kept_away| NoMember::CardsOutOfReach {
            name: name.clone(),
            kept_away,
        })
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
