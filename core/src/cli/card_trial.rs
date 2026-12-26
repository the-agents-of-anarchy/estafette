//! The trial that tells whether a card of a network can be made: one is written as every card is, under names no session reads, and taken away again.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use estafette_private_entry::{remove_file_if_present, with_cleanup_outcome};
use iroh::SecretKey;

use crate::cli::cards::{CardFailure, CardPlace, write_new_card};
use crate::dirs::{Directories, DirectoryFilesystem};
use crate::handle::Handle;
use crate::keys::render_public_key;
use crate::sidecar::SEED_BYTES;

/// How the name of the card file and of the directory a trial makes ends, which no card file's does.
const TRIAL_EXTENSION: &str = "trial";
/// How the name of a trial's key file ends.
const TRIAL_KEY_EXTENSION: &str = "key.trial";
/// What had happened when a trial could not take away what it made.
const CARD_MADE_ON_TRIAL: &str = "a card was made on trial";

/// Requires that a card of the network can be made, by making one of a fresh seed and taking it away with every directory made for it.
///
/// # Errors
///
/// Fails as the making of a card would, or when what the trial made cannot be taken away.
pub fn require_card_can_be_made(
    directories: &Directories,
    filesystem: &(impl DirectoryFilesystem + ?Sized),
    network: &Handle,
    fill_seed: impl FnOnce(&mut [u8; SEED_BYTES]),
) -> Result<(), CardFailure> {
    let mut seed = [0; SEED_BYTES];
    fill_seed(&mut seed);
    let name = trial_name(&seed);
    let cards_directory = directories.cards_directory(network);
    let place = CardPlace::holding(
        directories,
        network,
        cards_directory.join(format!("{name}.{TRIAL_EXTENSION}")),
        cards_directory.join(format!("{name}.{TRIAL_KEY_EXTENSION}")),
    );
    let stand_in = StandIn::for_the_first_missing_on_the_way_to(&cards_directory, &name);
    let made_at = |path: &Path| {
        stand_in
            .as_ref()
            .map_or_else(|| path.to_path_buf(), |stand_in| stand_in.path_for(path))
    };
    let tried = write_new_card(&place, made_at, filesystem, network, seed);
    let card_taken_away = taken_away(&made_at(&place.card_file));
    let key_taken_away = taken_away(&made_at(&place.key_file));
    let all_taken_away = stand_in.as_ref().map_or_else(
        || card_taken_away.and(key_taken_away),
        |stand_in| stand_in.taken_away_with(&made_at(&cards_directory)),
    );
    tried?;
    all_taken_away.map_err(|source| CardFailure::CardUnwritable {
        directory: cards_directory,
        source,
    })
}

/// A name that no card and no other trial has.
fn trial_name(seed: &[u8; SEED_BYTES]) -> String {
    render_public_key(&SecretKey::from_bytes(seed).public())
}

/// Removes the file, counting one that is not there as removed, and names it when it stays.
fn taken_away(file: &Path) -> io::Result<()> {
    remove_file_if_present(file).map_err(|failure| left_behind(file, failure))
}

/// The failure of a trial that made a card and left the path behind.
fn left_behind(path: &Path, failure: io::Error) -> io::Error {
    with_cleanup_outcome(io::Error::other(CARD_MADE_ON_TRIAL), path, Err(failure))
}

/// The directory a trial makes beside the first missing one on the way to the cards, so that nobody meets a directory that is taken away again.
struct StandIn {
    missing: PathBuf,
    made: PathBuf,
}

impl StandIn {
    /// The stand-in under the trial's name, none where every directory on the way stands or cannot be looked at.
    fn for_the_first_missing_on_the_way_to(cards_directory: &Path, name: &str) -> Option<Self> {
        cards_directory
            .ancestors()
            .take_while(|path| !path.as_os_str().is_empty() && is_missing(path))
            .last()
            .map(|missing| Self {
                missing: missing.to_path_buf(),
                made: missing.with_file_name(format!("{name}.{TRIAL_EXTENSION}")),
            })
    }

    /// Where the trial makes what the path names: beneath the stand-in, or at the path itself where it does not lead through the missing directory.
    fn path_for(&self, path: &Path) -> PathBuf {
        path.strip_prefix(&self.missing).map_or_else(
            |_not_beneath| path.to_path_buf(),
            |rest| self.made.components().chain(rest.components()).collect(),
        )
    }

    /// Removes the emptied directories from the given one up to the stand-in, which alone tells whether any stayed.
    fn taken_away_with(&self, deepest: &Path) -> io::Result<()> {
        for directory in deepest
            .ancestors()
            .take_while(|directory| directory.starts_with(&self.made) && *directory != self.made)
        {
            drop(fs::remove_dir(directory));
        }
        match fs::remove_dir(&self.made) {
            Err(failure) if failure.kind() != io::ErrorKind::NotFound => {
                Err(left_behind(&self.made, failure))
            }
            Ok(()) | Err(_) => Ok(()),
        }
    }
}

/// Whether nothing, not even a link, stands at a path that can be looked at.
fn is_missing(path: &Path) -> bool {
    matches!(fs::symlink_metadata(path), Err(failure) if failure.kind() == io::ErrorKind::NotFound)
}
