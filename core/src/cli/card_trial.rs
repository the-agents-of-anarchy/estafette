//! The trial that tells whether a card of a network can be made: one is written as every card is, under names no session reads, and taken away again.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use estafette_private_entry::{remove_file_if_present, with_cleanup_outcome};
use iroh::SecretKey;

use crate::cli::cards::{CardDirectories, CardFailure, CardPlace, write_new_card};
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
    let needed = CardDirectories::of(directories, network);
    let cards = TrialDirectory::for_the(&needed.cards, &name);
    let place = CardPlace {
        card_file: cards.path.join(format!("{name}.{TRIAL_EXTENSION}")),
        key_file: cards.path.join(format!("{name}.{TRIAL_KEY_EXTENSION}")),
        directories: CardDirectories {
            data: needed
                .data
                .as_deref()
                .map(|data| TrialDirectory::for_the(data, &name).path),
            cards: cards.path,
        },
    };
    let tried = write_new_card(&needed, &place, filesystem, network, seed);
    let left_behind: Vec<(&Path, io::Error)> = [&place.card_file, &place.key_file]
        .into_iter()
        .map(|file| (file.as_path(), remove_file_if_present(file)))
        .chain(
            cards
                .made
                .iter()
                .rev()
                .map(|made| (made.as_path(), remove_directory_if_present(made))),
        )
        .filter_map(|(path, removed)| removed.err().map(|failure| (path, failure)))
        .collect();
    tried?;
    if left_behind.is_empty() {
        return Ok(());
    }
    Err(CardFailure::CardUnwritable {
        directory: needed.cards,
        source: left_behind.into_iter().fold(
            io::Error::other(CARD_MADE_ON_TRIAL),
            |told, (path, failure)| with_cleanup_outcome(told, path, Err(failure)),
        ),
    })
}

/// A name that no card and no other trial has.
fn trial_name(seed: &[u8; SEED_BYTES]) -> String {
    render_public_key(&SecretKey::from_bytes(seed).public())
}

/// The directory a trial writes in for a directory a card needs, and the directories that the trial makes on the way there, each after the one that holds it.
struct TrialDirectory {
    path: PathBuf,
    made: Vec<PathBuf>,
}

impl TrialDirectory {
    /// The way to the directory that uses each one that stands as it stands and makes each missing one under the trial's name, so that nobody meets a directory that is taken away again.
    fn for_the(directory: &Path, name: &str) -> Self {
        let mut standing = PathBuf::new();
        let mut beneath_a_missing_one = Vec::new();
        let mut missing_ones = Vec::new();
        let mut trial = Self {
            path: PathBuf::new(),
            made: Vec::new(),
        };
        for step in directory.components() {
            match step {
                Component::ParentDir if !beneath_a_missing_one.is_empty() => {
                    beneath_a_missing_one.pop();
                    trial.path.push(step);
                }
                Component::Normal(_) if !beneath_a_missing_one.is_empty() => {
                    beneath_a_missing_one.push(step);
                    trial.make(step.as_os_str());
                }
                Component::Normal(_) if is_missing(&standing.join(step)) => {
                    beneath_a_missing_one.push(step);
                    let number = number_among(&mut missing_ones, standing.join(step));
                    trial.make(format!("{name}.{number}.{TRIAL_EXTENSION}").as_ref());
                }
                Component::Prefix(_)
                | Component::RootDir
                | Component::CurDir
                | Component::ParentDir
                | Component::Normal(_) => {
                    standing.push(step);
                    trial.path.push(step);
                }
            }
        }
        trial
    }

    /// Takes the way on into a directory of this name that the trial makes.
    fn make(&mut self, name: &OsStr) {
        self.path.push(name);
        self.made.push(self.path.clone());
    }
}

/// The number of the missing directory among those met, the same whenever the way leads through it again.
fn number_among(met: &mut Vec<PathBuf>, missing: PathBuf) -> usize {
    let number = met
        .iter()
        .take_while(|earlier| **earlier != missing)
        .count();
    if number == met.len() {
        met.push(missing);
    }
    number
}

/// Removes the empty directory, counting one that is not there as removed.
fn remove_directory_if_present(directory: &Path) -> io::Result<()> {
    match fs::remove_dir(directory) {
        Err(failure) if failure.kind() == io::ErrorKind::NotFound => Ok(()),
        removed => removed,
    }
}

/// Whether nothing, not even a link, stands at a path that can be looked at.
fn is_missing(path: &Path) -> bool {
    matches!(fs::symlink_metadata(path), Err(failure) if failure.kind() == io::ErrorKind::NotFound)
}
