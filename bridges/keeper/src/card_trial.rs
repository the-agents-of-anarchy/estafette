//! The trial that tells whether a card of a network can be made: one is written as every card is, under names no session reads, and taken away again.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use estafette::dirs::{DirectoryFilesystem, OperatingSystemFilesystem};
use estafette::handle::Handle;
use estafette::keys::render_public_key;
use estafette_private_entry::with_cleanup_outcome;
use iroh::SecretKey;

use crate::cards::{CardFailure, CardPlace, write_new_card};
use crate::kept_directories::KeptDirectories;
use crate::sidecar::SEED_BYTES;

/// How the name of the card file and of the directory a trial makes ends, which no card file's does.
const TRIAL_EXTENSION: &str = "trial";
/// How the name of a trial's key file ends.
const TRIAL_KEY_EXTENSION: &str = "key.trial";
/// What had happened when a trial could not take away what it made.
const CARD_MADE_ON_TRIAL: &str = "a card was made on trial";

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

/// Tells whether a card of the network can be made, by making one of a fresh seed and taking it away with every directory made for it, none where the way to the cards holds a `..`, which is not tried.
///
/// # Errors
///
/// Fails as the making of a card would, or when what the trial made cannot be taken away.
pub fn trial_of_a_card(
    directories: &KeptDirectories,
    filesystem: &(impl TrialFilesystem + ?Sized),
    network: &Handle,
    fill_seed: impl FnOnce(&mut [u8; SEED_BYTES]),
) -> Option<Result<(), CardFailure>> {
    let cards = directories.cards_directory(network);
    if cards.components().any(|step| step == Component::ParentDir) {
        return None;
    }
    let mut seed = [0; SEED_BYTES];
    fill_seed(&mut seed);
    let name = trial_name(&seed);
    let stand_in = StandIn::for_the_first_missing_on_the_way_to(&cards, &name, filesystem);
    let place = CardPlace::of(
        directories,
        network,
        &cards.join(format!("{name}.{TRIAL_EXTENSION}")),
        &cards.join(format!("{name}.{TRIAL_KEY_EXTENSION}")),
        |path| {
            stand_in
                .as_ref()
                .map_or_else(|| path.to_path_buf(), |stand_in| stand_in.path_for(path))
        },
    );
    let tried = write_new_card(&place, filesystem, network, seed);
    let taken_away = take_away(&place, stand_in.as_ref(), filesystem);
    Some(tried.and(taken_away))
}

/// Removes the files of the place and every directory that the trial made for them, naming each path that stayed.
fn take_away(
    place: &CardPlace,
    stand_in: Option<&StandIn>,
    filesystem: &(impl TrialFilesystem + ?Sized),
) -> Result<(), CardFailure> {
    let files = [&place.card_file, &place.key_file]
        .map(|file| (file.as_path(), filesystem.remove_file_if_present(file)));
    let directories_made = place
        .cards()
        .made_at
        .ancestors()
        .take_while(|directory| {
            stand_in.is_some_and(|stand_in| directory.starts_with(&stand_in.made))
        })
        .map(|directory| (directory, filesystem.remove_directory_if_present(directory)));
    let left_behind: Vec<(&Path, io::Error)> = files
        .into_iter()
        .chain(directories_made)
        .filter_map(|(path, removed)| removed.err().map(|failure| (path, failure)))
        .collect();
    if left_behind.is_empty() {
        return Ok(());
    }
    Err(CardFailure::CardUnwritable {
        directory: place.cards().named.clone(),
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

/// The directory a trial makes beside the first missing one on the way to the cards, so that nobody meets a directory that is taken away again.
struct StandIn {
    missing: PathBuf,
    made: PathBuf,
}

impl StandIn {
    /// The stand-in under the trial's name, none where every directory on the way stands or cannot be looked at.
    fn for_the_first_missing_on_the_way_to(
        cards: &Path,
        name: &str,
        filesystem: &(impl TrialFilesystem + ?Sized),
    ) -> Option<Self> {
        cards
            .ancestors()
            .take_while(|path| !path.as_os_str().is_empty() && filesystem.nothing_stands_at(path))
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
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::kept_directories::{EVERY_BASE_NEEDED, KeeperFilesystem};
    use crate::scratch_directory::{ScratchDirectory, scratch_directory};
    use crate::scratch_environment::scratch_environment;
    use estafette::dirs::{DirectoryFilesystem, OperatingSystemFilesystem};

    const NETWORK: &str = "local";
    const SEED: u8 = 7;
    /// What the system says when it refuses a removal.
    const REFUSAL: &str = "the removal is refused";

    /// The operating system's files, where no removal of a path that is picked succeeds, and every path that stayed with the reason.
    struct KeepsWhatIsPicked {
        filesystem: OperatingSystemFilesystem,
        is_picked: fn(&Path) -> bool,
        kept: RefCell<Vec<String>>,
    }

    impl KeepsWhatIsPicked {
        fn removed(
            &self,
            path: &Path,
            remove: impl FnOnce(&Path) -> io::Result<()>,
        ) -> io::Result<()> {
            let removed = if (self.is_picked)(path) {
                Err(io::Error::other(REFUSAL))
            } else {
                remove(path)
            };
            if let Err(failure) = &removed {
                self.kept
                    .borrow_mut()
                    .push(format!("; {} was left behind: {failure}", path.display()));
            }
            removed
        }
    }

    impl DirectoryFilesystem for KeepsWhatIsPicked {
        fn create_private_directory(&self, path: &Path) -> io::Result<()> {
            self.filesystem.create_private_directory(path)
        }

        fn user_id(&self) -> u32 {
            self.filesystem.user_id()
        }
    }

    impl KeeperFilesystem for KeepsWhatIsPicked {
        fn whole_path(&self, path: &Path) -> io::Result<PathBuf> {
            self.filesystem.whole_path(path)
        }
    }

    impl TrialFilesystem for KeepsWhatIsPicked {
        fn nothing_stands_at(&self, path: &Path) -> bool {
            self.filesystem.nothing_stands_at(path)
        }

        fn remove_file_if_present(&self, path: &Path) -> io::Result<()> {
            self.removed(path, |path| self.filesystem.remove_file_if_present(path))
        }

        fn remove_directory_if_present(&self, path: &Path) -> io::Result<()> {
            self.removed(path, |path| {
                self.filesystem.remove_directory_if_present(path)
            })
        }
    }

    /// What the trial answers, in a cards directory that stands or is missing, where the picked paths cannot be removed, with what it is to answer.
    fn answer_and_expected(cards_stand: bool, is_picked: fn(&Path) -> bool) -> [String; 2] {
        let root: ScratchDirectory = scratch_directory("card-trial", "kept");
        let network: Handle = NETWORK.parse().unwrap();
        let filesystem = KeepsWhatIsPicked {
            filesystem: OperatingSystemFilesystem::of_this_process().unwrap(),
            is_picked,
            kept: RefCell::new(Vec::new()),
        };
        let directories = KeptDirectories::establish_where_writable(
            scratch_environment(&root),
            &filesystem,
            EVERY_BASE_NEEDED,
        )
        .unwrap();
        let cards = directories.cards_directory(&network);
        if cards_stand {
            filesystem.create_private_directory(&cards).unwrap();
        }

        let answer = trial_of_a_card(&directories, &filesystem, &network, |seed| {
            seed.fill(SEED);
        })
        .unwrap();

        let kept = filesystem.kept.borrow().concat();
        assert!(!kept.is_empty(), "no removal was refused");
        [
            answer.map_or_else(
                |failure| failure.to_string(),
                |()| "a card can be made".to_owned(),
            ),
            format!(
                "cannot write a card in {}: a card was made on trial{kept}",
                cards.display()
            ),
        ]
    }

    #[test]
    fn session_from_what_it_is_handed_decision_7_a_trial_names_every_path_it_could_not_take_away() {
        let picks: [fn(&Path) -> bool; 4] = [
            |path| path.to_string_lossy().ends_with(TRIAL_KEY_EXTENSION),
            |path| !path.to_string_lossy().ends_with(TRIAL_KEY_EXTENSION),
            Path::is_dir,
            |_every_path| true,
        ];
        for (index, is_picked) in picks.into_iter().enumerate() {
            let [answer, expected] = answer_and_expected(false, is_picked);
            assert_eq!(
                answer, expected,
                "pick {index}, the cards directory missing"
            );
        }
        for (index, is_picked) in [picks[0], picks[1], picks[3]].into_iter().enumerate() {
            let [answer, expected] = answer_and_expected(true, is_picked);
            assert_eq!(
                answer, expected,
                "pick {index}, the cards directory standing"
            );
        }
    }
}
