//! The cards and keys of one network's members as this machine keeps them: a card file for each name, and beside it the key file whose lock a session holds.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use estafette::clock::MonotonicTime;
use estafette::dirs::{DirectoryFilesystem, OperatingSystemFilesystem};
use estafette::handle::Handle;
use iroh::PublicKey;

use crate::card::Card;
use crate::card_trial::trial_of_a_card;
use crate::cards::{
    CardFailure, CardRegistryReader, Listing, SeedSource, card_files_of, card_name_of,
    create_card_in_registry, listing, make_cards_directory, require_name_is_free,
};
use crate::in_the_way::{FileTextReader, LinkToNothing, tells_of_a_closed_directory};
use crate::kept_directories::KeptDirectories;
use crate::member_refused::{
    CardsKeptAway, DoctorOfTheFiles, MemberRefused, kept_from_a_member_message,
};
use crate::sidecar;
use crate::sidecar::{HeldSidecar, SidecarError};

/// Where a session gets the key of a name, new or kept.
#[derive(Clone)]
pub struct CardFiles {
    directories: KeptDirectories,
    network: Handle,
    filesystem: OperatingSystemFilesystem,
    fill_seed: SeedSource,
}

impl CardFiles {
    /// The card files of the network in the directories, a new key made of a seed from the source.
    #[must_use]
    pub const fn new(
        directories: KeptDirectories,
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
    fn doctor_command(&self) -> DoctorOfTheFiles {
        DoctorOfTheFiles::of(&self.network, &self.directories)
    }

    /// The key of every member kept here, as `registry_keys` reads them.
    ///
    /// # Errors
    /// `MembersUnread` when the cards directory exists and cannot be read, or nobody can tell whether it does.
    pub fn keys_of_every_member(&self) -> Result<Vec<PublicKey>, MembersUnread> {
        registry_keys(&self.directories, &self.network, &self.filesystem)
            .map_err(|unread| self.members_unread(unread))
    }

    /// The name and the key of every member kept here, and what is wrong with each card that cannot be used.
    ///
    /// # Errors
    /// `MembersUnread`, as `keys_of_every_member` answers.
    pub fn listing(&self) -> Result<Listing, MembersUnread> {
        listing(&self.filesystem, &self.directories, &self.network).map_err(|source| {
            self.members_unread(RegistryFailure::of(
                &self.directories,
                &self.network,
                source,
            ))
        })
    }

    /// Why nobody can tell who is kept here, with what a person does about it where a directory is closed.
    fn members_unread(&self, unread: RegistryFailure) -> MembersUnread {
        if unread.is_of_a_closed_directory() {
            MembersUnread::KeptAway(self.kept_away_by(&unread))
        } else {
            MembersUnread::Unreadable(unread)
        }
    }

    /// Makes the name's card, with a fresh key unless its key file already stands, and returns its public key.
    ///
    /// # Errors
    /// `NotMade` when a card of the name stands or none can be written; `HeldWithoutAMember` when another holder keeps the lock of a key file that has to be replaced first.
    pub fn make_card(&self, name: &Handle) -> Result<PublicKey, MemberRefused> {
        create_card_in_registry(
            &self.directories,
            &self.filesystem,
            &self.network,
            name,
            |seed| (self.fill_seed)(seed),
        )
        .map_err(|refusal| self.why_no_member_is_made(name, &refusal))
    }

    /// The directory of these cards, whether or not it stands.
    pub fn cards_directory(&self) -> PathBuf {
        self.directories.cards_directory(&self.network)
    }

    /// Refuses the files that stand under the name as `make_card` would, and makes nothing.
    ///
    /// # Errors
    /// What `make_card` answers of the same files.
    pub fn require_name_is_free(&self, name: &Handle) -> Result<(), MemberRefused> {
        require_name_is_free(&self.directories, &self.network, name)
            .map_err(|refusal| self.why_no_member_is_made(name, &refusal))
    }

    /// The refusal of a member that was not made: for one that is kept already, for a key that its holder lets go by itself, and for what a person has to end.
    fn why_no_member_is_made(&self, name: &Handle, refusal: &CardFailure) -> MemberRefused {
        if refusal.is_of_a_held_key() {
            MemberRefused::HeldWithoutAMember { name: name.clone() }
        } else if refusal.is_of_an_existing_card() {
            MemberRefused::NotMade {
                reason: format!(
                    "A member named {} is kept already. If that is you, call `join` without `new`; if not, choose another name.",
                    name.as_str()
                ),
            }
        } else {
            self.not_made(name, refusal)
        }
    }

    /// Has the filesystem make the directory of these cards where it is missing, for the member of the name.
    ///
    /// # Errors
    /// `NotMade`, as `make_card` answers where no directory for the card can be made.
    pub fn make_directory(
        &self,
        name: &Handle,
        filesystem: &impl DirectoryFilesystem,
    ) -> Result<(), MemberRefused> {
        make_cards_directory(&self.directories, filesystem, &self.network)
            .map_err(|refusal| self.not_made(name, &refusal))
    }

    /// The refusal of the member of the name that the directory of these cards does not take, for what the system says of it.
    pub fn untaken(&self, name: &Handle, source: io::Error) -> MemberRefused {
        let refusal = CardFailure::CardUnwritable {
            directory: self.cards_directory(),
            source,
        };
        self.not_made(name, &refusal)
    }

    /// The refusal of a member that the disk does not take, with the act that ends that.
    fn not_made(&self, name: &Handle, refusal: &CardFailure) -> MemberRefused {
        MemberRefused::NotMade {
            reason: kept_from_a_member_message(name, &refusal.with_its_act(&self.filesystem)),
        }
    }

    /// The public key of the member kept under the name.
    ///
    /// # Errors
    /// `NameUnknown` or `CardsOutOfReach` when there is none or none can be reached, `Unusable` when its card file is unreadable or no card usable on the network.
    pub fn kept_key(&self, name: &Handle) -> Result<PublicKey, MemberRefused> {
        self.read_card(name)?
            .check_usable_on(self.network.as_str())
            .map_err(|_unusable| self.unusable())
    }

    /// Validates the key file of the name's card against the card's public key and takes its lock within the lock retry window, pausing between tries on the clock.
    ///
    /// # Errors
    /// `Held` when another holder keeps the lock past the window; `Unusable` for a key file that cannot be used.
    pub async fn hold_key(
        &self,
        name: &Handle,
        public_key: &PublicKey,
        clock: &dyn MonotonicTime,
    ) -> Result<HeldSidecar, MemberRefused> {
        let key_file = self.directories.card_sidecar_file(&self.network, name);
        sidecar::claim(&key_file, public_key.as_bytes(), clock)
            .await
            .map_err(|refusal| self.claim_refusal(name, refusal))
    }

    /// The refusal of a key file that could not be claimed, one whose lock is still taken told from the rest.
    fn claim_refusal(&self, name: &Handle, refusal: SidecarError) -> MemberRefused {
        match refusal {
            SidecarError::LinkedToNothing(link) => MemberRefused::LinkedToNothing {
                name: name.clone(),
                link,
            },
            SidecarError::CardHeld => MemberRefused::Held,
            SidecarError::Invalid(_) | SidecarError::Io(_) => self.unusable(),
        }
    }

    /// The card in the name's file, refused as `kept_key` says.
    fn read_card(&self, name: &Handle) -> Result<Card, MemberRefused> {
        let card_file = self.directories.card_file(&self.network, name);
        let text = self.filesystem.read_text(&card_file).map_err(|unread| {
            if unread.kind() == io::ErrorKind::NotFound {
                self.why_no_card_is_found(name)
            } else {
                self.why_the_cards_are_out_of_reach(name)
                    .unwrap_or_else(|| self.unusable())
            }
        })?;
        text.parse().map_err(|_invalid| self.unusable())
    }

    /// The refusal of a card or of a key beside it that is none.
    fn unusable(&self) -> MemberRefused {
        MemberRefused::Unusable {
            doctor: self.doctor_command(),
        }
    }

    /// What a session is told of a name without a card: which link to nothing has its file or its key's, else which directory keeps cards from being read or made, or, where none does, that no card here has that name and which have one near it.
    fn why_no_card_is_found(&self, name: &Handle) -> MemberRefused {
        self.link_to_nothing_under(name)
            .or_else(|| self.why_the_cards_are_out_of_reach(name))
            .or_else(|| self.why_the_disk_takes_no_card(name))
            .unwrap_or_else(|| MemberRefused::NameUnknown {
                name: name.clone(),
                near: self.names_near(name),
            })
    }

    /// The refusal of the name whose card or key is a link to nothing, none where neither is.
    fn link_to_nothing_under(&self, name: &Handle) -> Option<MemberRefused> {
        [
            self.directories.card_file(&self.network, name),
            self.directories.card_sidecar_file(&self.network, name),
        ]
        .iter()
        .find_map(|file| LinkToNothing::at(file, &self.filesystem))
        .map(|link| MemberRefused::LinkedToNothing {
            name: name.clone(),
            link,
        })
    }

    /// The names of the cards here that are one slip away from the name, in their order.
    fn names_near(&self, name: &Handle) -> Vec<Handle> {
        let mut near: Vec<Handle> =
            card_files_in(&self.directories, &self.network, &self.filesystem)
                .unwrap_or_default()
                .iter()
                .filter_map(|path| card_name_of(path).ok())
                .filter(|card| is_one_slip_from(card, name))
                .collect();
        near.sort_by(|first, second| first.as_str().cmp(second.as_str()));
        near
    }

    /// The closed directory that keeps the cards from being read, none where they can be read or fail to for another cause.
    fn why_the_cards_are_out_of_reach(&self, name: &Handle) -> Option<MemberRefused> {
        card_files_in(&self.directories, &self.network, &self.filesystem)
            .err()
            .filter(RegistryFailure::is_of_a_closed_directory)
            .map(|closed| MemberRefused::CardsOutOfReach {
                name: name.clone(),
                kept_away: self.kept_away_by(&closed),
            })
    }

    /// The cards kept away by the closed directory at which their reading failed.
    fn kept_away_by(&self, closed: &RegistryFailure) -> CardsKeptAway {
        CardsKeptAway::of(
            closed.to_string(),
            &closed.path,
            &closed.source,
            &self.filesystem,
        )
    }

    /// The directory that keeps a card of the name from being made, none where one can be made or none is tried, or where the directory is refused as one not private to the user.
    fn why_the_disk_takes_no_card(&self, name: &Handle) -> Option<MemberRefused> {
        trial_of_a_card(&self.directories, &self.filesystem, &self.network, |seed| {
            (self.fill_seed)(seed);
        })?
        .err()
        .and_then(|failure| failure.kept_away(&self.filesystem))
        .map(|kept_away| MemberRefused::CardsOutOfReach {
            name: name.clone(),
            kept_away,
        })
    }
}

/// Why nobody can tell which members are kept in a network.
#[derive(Debug)]
pub enum MembersUnread {
    /// A directory is closed to the user, which the refusal names with what a person does about it.
    KeptAway(CardsKeptAway),
    Unreadable(RegistryFailure),
}

impl fmt::Display for MembersUnread {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::KeptAway(kept_away) => kept_away.fmt(formatter),
            Self::Unreadable(failure) => failure.fmt(formatter),
        }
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
    fn of(directories: &KeptDirectories, network: &Handle, source: io::Error) -> Self {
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
    directories: &KeptDirectories,
    network: &Handle,
    registry: &(dyn CardRegistryReader + Send + Sync),
) -> Result<Vec<PathBuf>, RegistryFailure> {
    card_files_of(registry, directories, network)
        .map_err(|source| RegistryFailure::of(directories, network, source))
}

/// Whether a living session holds the key of a member kept here, a key that cannot be looked at being taken for free.
pub fn a_session_holds_a_key_in(
    directories: &KeptDirectories,
    network: &Handle,
    registry: &(dyn CardRegistryReader + Send + Sync),
) -> bool {
    card_files_in(directories, network, registry)
        .unwrap_or_default()
        .iter()
        .filter_map(|card_file| card_name_of(card_file).ok())
        .any(|name| {
            sidecar::is_held(&directories.card_sidecar_file(network, &name)).unwrap_or(false)
        })
}

/// The key of every card of the network's registry whose name and text are valid.
///
/// # Errors
/// `RegistryFailure` when the registry's directory exists and cannot be read, or a directory on the way to it cannot be entered.
fn registry_keys(
    directories: &KeptDirectories,
    network: &Handle,
    registry: &(dyn CardRegistryReader + Send + Sync),
) -> Result<Vec<PublicKey>, RegistryFailure> {
    Ok(card_files_in(directories, network, registry)?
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

/// Whether one character added, left out or changed, or two neighbors swapped, make the one name of the other.
fn is_one_slip_from(one: &Handle, other: &Handle) -> bool {
    let (mut one, mut other) = (one.as_str().as_bytes(), other.as_str().as_bytes());
    while let ([first, one_rest @ ..], [same, other_rest @ ..]) = (one, other)
        && first == same
    {
        (one, other) = (one_rest, other_rest);
    }
    while let ([one_rest @ .., last], [other_rest @ .., same]) = (one, other)
        && last == same
    {
        (one, other) = (one_rest, other_rest);
    }
    match (one, other) {
        ([] | [_], [] | [_]) => true,
        ([first, second], [third, fourth]) => first == fourth && second == third,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_tools_decision_8_a_name_is_one_slip_from_every_one_that_one_edit_makes_of_it_both_ways()
    {
        let name = "parser";
        let handle = |text: &str| text.parse::<Handle>().unwrap();
        for at in 1..name.len() {
            let (before, after) = name.split_at(at);
            let mut chars: Vec<char> = name.chars().collect();
            chars.swap(at - 1, at);
            let swapped: String = chars.into_iter().collect();
            for slip in [
                format!("{before}x{after}"),
                format!("{before}{}", after.get(1..).unwrap()),
                format!("{before}x{}", after.get(1..).unwrap()),
                swapped,
            ] {
                assert!(is_one_slip_from(&handle(&slip), &handle(name)), "{slip}");
                assert!(is_one_slip_from(&handle(name), &handle(&slip)), "{slip}");
            }
        }
    }

    #[test]
    fn five_tools_decision_8_a_name_is_not_one_slip_from_one_that_takes_two() {
        for (one, other) in [
            ("ben", "eva"),
            ("ben", "benno"),
            ("parser", "praesr"),
            ("parser", "xarsex"),
            ("parser", "pxaser"),
            ("parser", "prxser"),
            ("abc", "cba"),
        ] {
            let (one, other): (Handle, Handle) = (one.parse().unwrap(), other.parse().unwrap());
            assert!(!is_one_slip_from(&one, &other), "{one:?} {other:?}");
            assert!(!is_one_slip_from(&other, &one), "{one:?} {other:?}");
        }
    }
}
