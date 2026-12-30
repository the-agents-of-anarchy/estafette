#![expect(
    clippy::disallowed_methods,
    reason = "here a private directory is made and judged"
)]

use std::fmt;
use std::fs::{self, File, Permissions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::entry::{EntryFacts, EntryKind, UntrustedEntry, same_entry};
use crate::modes::{GROUP_AND_OTHER_PERMISSION_BITS, OWNER_ONLY_DIRECTORY_MODE};
use crate::shell_word::shell_word;

/// The name by which a directory reaches itself, which the system looks up only for a user who may enter it.
pub const ITSELF_FROM_INSIDE: &str = ".";

/// What stops an existing entry from being used as a private directory of the user.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DirectoryFinding {
    Untrusted(UntrustedEntry),
    /// Another user's, and the user may not enter it, so nothing in it is ever read or written.
    ClosedByItsOwner {
        owner: u32,
        user: u32,
    },
    NotADirectory,
    GrantsAccessBeyondOwner {
        permission_bits: u32,
    },
}

impl DirectoryFinding {
    /// Whether the user ends the finding with a `chmod` of the directory, the command its refusal then names.
    const fn is_closed_by_chmod(self) -> bool {
        match self {
            Self::GrantsAccessBeyondOwner { .. } => true,
            Self::Untrusted(_) | Self::ClosedByItsOwner { .. } | Self::NotADirectory => false,
        }
    }
}

impl fmt::Display for DirectoryFinding {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Untrusted(untrusted) => untrusted.fmt(formatter),
            Self::ClosedByItsOwner { owner, user } => UntrustedEntry::OwnedByAnotherUser {
                owner: *owner,
                user: *user,
            }
            .fmt(formatter),
            Self::NotADirectory => write!(formatter, "not a directory"),
            Self::GrantsAccessBeyondOwner { permission_bits } => write!(
                formatter,
                "mode {permission_bits:04o}, which grants access to group or other"
            ),
        }
    }
}

/// Says what stops the entry from being a directory of the user that grants nothing to group or other, none when nothing does.
#[must_use]
const fn directory_finding(facts: EntryFacts, user_id: u32) -> Option<DirectoryFinding> {
    match facts.kind {
        EntryKind::SymbolicLink => Some(DirectoryFinding::Untrusted(UntrustedEntry::SymbolicLink)),
        EntryKind::RegularFile | EntryKind::Other => Some(DirectoryFinding::NotADirectory),
        EntryKind::Directory if facts.owner_user_id != user_id => Some(
            DirectoryFinding::Untrusted(UntrustedEntry::OwnedByAnotherUser {
                owner: facts.owner_user_id,
                user: user_id,
            }),
        ),
        EntryKind::Directory if facts.permission_bits & GROUP_AND_OTHER_PERMISSION_BITS != 0 => {
            Some(DirectoryFinding::GrantsAccessBeyondOwner {
                permission_bits: facts.permission_bits,
            })
        }
        EntryKind::Directory => None,
    }
}

/// An existing directory that is refused, with the directory and what was found.
#[derive(Debug, Eq, PartialEq)]
pub struct ExistingDirectoryRefused {
    pub path: PathBuf,
    pub found: DirectoryFinding,
}

impl ExistingDirectoryRefused {
    /// Names the refused directory and what was found there.
    fn of(path: &Path, found: DirectoryFinding) -> Self {
        Self {
            path: path.to_path_buf(),
            found,
        }
    }
}

impl fmt::Display for ExistingDirectoryRefused {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{} already exists and is {}; it must be a directory of yours with no access for group or other",
            self.path.display(),
            self.found
        )?;
        if self.found.is_closed_by_chmod() {
            write!(
                formatter,
                ": run `chmod {OWNER_ONLY_DIRECTORY_MODE:o} {}`",
                shell_word(&self.path)
            )?;
        }
        Ok(())
    }
}

impl std::error::Error for ExistingDirectoryRefused {}

impl From<ExistingDirectoryRefused> for io::Error {
    fn from(refusal: ExistingDirectoryRefused) -> Self {
        Self::new(io::ErrorKind::PermissionDenied, refusal)
    }
}

/// Whether the failure refuses a directory that stands and is not private to the user who could enter it, where every other failure is the disk's.
#[must_use]
pub fn is_unsafe_directory(failure: &io::Error) -> bool {
    finding_that_refused(failure).is_some_and(|found| match found {
        DirectoryFinding::ClosedByItsOwner { .. } => false,
        DirectoryFinding::Untrusted(_)
        | DirectoryFinding::NotADirectory
        | DirectoryFinding::GrantsAccessBeyondOwner { .. } => true,
    })
}

/// Whether the failure refuses a directory of the user for its mode alone, whose text then names the command that closes it.
#[must_use]
pub fn is_directory_open_beyond_its_owner(failure: &io::Error) -> bool {
    finding_that_refused(failure).is_some_and(DirectoryFinding::is_closed_by_chmod)
}

/// What was found at the directory the failure refuses, none where it refuses none.
fn finding_that_refused(failure: &io::Error) -> Option<DirectoryFinding> {
    failure
        .get_ref()
        .and_then(|refusal| refusal.downcast_ref::<ExistingDirectoryRefused>())
        .map(|refused| refused.found)
}

/// Refuses the entry the facts describe unless it is a private directory of the user, naming the path.
///
/// # Errors
///
/// `ExistingDirectoryRefused` naming the path and what was found.
pub fn require_private_directory(
    user_id: u32,
    path: &Path,
    facts: EntryFacts,
) -> Result<(), ExistingDirectoryRefused> {
    directory_finding(facts, user_id).map_or(Ok(()), |found| {
        Err(ExistingDirectoryRefused::of(path, found))
    })
}

/// Creates the directory with its missing parents, private to the user, or refuses an existing directory the user may not trust.
///
/// # Errors
///
/// Fails when a directory cannot be created or inspected, or with an `ExistingDirectoryRefused` inside the error when the entry already there is not a private directory of the user.
pub fn create_private_directory(user_id: u32, path: &Path) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    match fs::DirBuilder::new()
        .mode(OWNER_ONLY_DIRECTORY_MODE)
        .create(path)
    {
        Ok(()) => make_directory_private_opened_by(user_id, path, |path: &Path| File::open(path)),
        Err(failure) if failure.kind() == io::ErrorKind::AlreadyExists => {
            require_standing_private_directory(user_id, path)
        }
        Err(failure) => Err(failure),
    }
}

/// Refuses what stands at the path where `create_private_directory` refuses it as unsafe, and changes nothing on the disk: a missing directory passes, and so does one that the disk alone withholds.
///
/// # Errors
///
/// An `ExistingDirectoryRefused` inside the error, for which `is_unsafe_directory` holds.
pub fn refuse_unsafe_standing_directory(user_id: u32, path: &Path) -> io::Result<()> {
    match require_standing_private_directory(user_id, path) {
        Err(failure) if is_unsafe_directory(&failure) => Err(failure),
        Err(_) | Ok(()) => Ok(()),
    }
}

/// Refuses the entry that stands at the path unless it is a private directory that the user may enter, telling another user's directory that the user may not enter from one that is open to it.
fn require_standing_private_directory(user_id: u32, path: &Path) -> io::Result<()> {
    let found = match directory_finding(EntryFacts::at(path)?, user_id) {
        Some(DirectoryFinding::Untrusted(UntrustedEntry::OwnedByAnotherUser { owner, user }))
            if may_not_be_entered(path) =>
        {
            DirectoryFinding::ClosedByItsOwner { owner, user }
        }
        Some(found) => found,
        None => return fs::symlink_metadata(path.join(ITSELF_FROM_INSIDE)).map(drop),
    };
    Err(ExistingDirectoryRefused::of(path, found).into())
}

/// Whether the system refuses the user every path through the directory.
fn may_not_be_entered(directory: &Path) -> bool {
    matches!(fs::symlink_metadata(directory.join(ITSELF_FROM_INSIDE)), Err(denied) if denied.kind() == io::ErrorKind::PermissionDenied)
}

/// Reads the entry at the path without following a link and refuses it unless it is a private directory of the user, returning what was read.
fn inspect_private_directory_by_name(user_id: u32, path: &Path) -> io::Result<fs::Metadata> {
    let named = fs::symlink_metadata(path)?;
    require_private_directory(user_id, path, EntryFacts::of(&named))?;
    Ok(named)
}

/// Sets the directory private through the descriptor the open gave, refusing an entry that is not the user's private directory or was swapped after the open.
fn make_directory_private_opened_by(
    user_id: u32,
    path: &Path,
    open: impl FnOnce(&Path) -> io::Result<File>,
) -> io::Result<()> {
    let directory = match open(path) {
        Ok(directory) => directory,
        Err(denied) if denied.kind() == io::ErrorKind::PermissionDenied => {
            return make_unreadable_directory_private_by_name(user_id, path);
        }
        Err(failure) => return Err(failure),
    };
    let opened = directory.metadata()?;
    let named = inspect_private_directory_by_name(user_id, path)?;
    if !same_entry(&opened, &named) {
        return Err(ExistingDirectoryRefused::of(
            path,
            DirectoryFinding::Untrusted(UntrustedEntry::ReplacedWhileOpened),
        )
        .into());
    }
    directory.set_permissions(Permissions::from_mode(OWNER_ONLY_DIRECTORY_MODE))
}

/// Sets the directory private by its name when the open was denied, refusing an entry that is not a private directory of the user.
fn make_unreadable_directory_private_by_name(user_id: u32, path: &Path) -> io::Result<()> {
    inspect_private_directory_by_name(user_id, path)?;
    fs::set_permissions(path, Permissions::from_mode(OWNER_ONLY_DIRECTORY_MODE))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::process_user_id;
    use crate::modes::PERMISSION_BITS_MASK;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;

    const THE_USER: u32 = 1000;
    const OWNERS_AROUND_THE_USER: [u32; 4] = [0, 999, 1000, 1001];
    const PERMISSION_BIT_COMBINATIONS: u32 = 0o1000;
    const ENTRY_KINDS: [EntryKind; 4] = [
        EntryKind::Directory,
        EntryKind::RegularFile,
        EntryKind::SymbolicLink,
        EntryKind::Other,
    ];
    const LOOSE_DIRECTORY_MODE: u32 = 0o755;
    const OWNER_WRITE_AND_SEARCH_ONLY_MODE: u32 = 0o300;
    const MODES_OPEN_TO_GROUP_ALONE: [u32; 3] = [0o070, 0o750, 0o040];
    const MODES_OPEN_TO_OTHER_ALONE: [u32; 3] = [0o007, 0o705, 0o004];
    const MODES_CLOSED_TO_GROUP_AND_OTHER: [u32; 3] = [0o700, 0o500, 0o000];
    const GROUP_AND_OTHER_BIT_COMBINATIONS: u32 = 0o100;

    fn every_loose_directory_mode() -> impl Iterator<Item = u32> {
        (1..GROUP_AND_OTHER_BIT_COMBINATIONS).map(|bits| OWNER_ONLY_DIRECTORY_MODE | bits)
    }

    fn every_entry_around_the_user() -> impl Iterator<Item = EntryFacts> {
        ENTRY_KINDS.into_iter().flat_map(|kind| {
            OWNERS_AROUND_THE_USER.into_iter().flat_map(move |owner| {
                (0..PERMISSION_BIT_COMBINATIONS).map(move |permission_bits| EntryFacts {
                    kind,
                    owner_user_id: owner,
                    permission_bits,
                })
            })
        })
    }

    fn scratch_directory(label: &str) -> PathBuf {
        crate::this_process_directory::fresh_directory_of_this_process_in(
            &std::env::temp_dir(),
            &format!("estafette-private-entry-{label}"),
        )
        .unwrap()
    }

    fn this_user() -> u32 {
        process_user_id().unwrap()
    }

    fn mode_of(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & PERMISSION_BITS_MASK
    }

    fn refusal_inside(failure: &io::Error) -> &ExistingDirectoryRefused {
        failure
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<ExistingDirectoryRefused>())
            .unwrap()
    }

    #[test]
    fn spec_3_3_an_existing_entry_is_a_usable_directory_exactly_when_it_is_the_users_and_grants_nothing_beyond_its_owner_runtime_directory_is_private_or_refused()
     {
        for facts in every_entry_around_the_user() {
            let usable = facts.kind == EntryKind::Directory
                && facts.owner_user_id == THE_USER
                && facts.permission_bits & GROUP_AND_OTHER_PERMISSION_BITS == 0;
            assert_eq!(
                directory_finding(facts, THE_USER).is_none(),
                usable,
                "{facts:?}"
            );
        }
    }

    #[test]
    fn spec_3_3_a_directory_open_to_group_alone_or_to_other_alone_is_refused_and_one_closed_to_both_is_usable_runtime_directory_is_private_or_refused()
     {
        let directory_with_mode = |permission_bits| EntryFacts {
            kind: EntryKind::Directory,
            owner_user_id: THE_USER,
            permission_bits,
        };
        for mode in MODES_OPEN_TO_GROUP_ALONE
            .into_iter()
            .chain(MODES_OPEN_TO_OTHER_ALONE)
        {
            assert_eq!(
                directory_finding(directory_with_mode(mode), THE_USER),
                Some(DirectoryFinding::GrantsAccessBeyondOwner {
                    permission_bits: mode
                }),
                "mode {mode:04o}"
            );
        }
        for mode in MODES_CLOSED_TO_GROUP_AND_OTHER {
            assert_eq!(
                directory_finding(directory_with_mode(mode), THE_USER),
                None,
                "mode {mode:04o}"
            );
        }
    }

    #[test]
    fn spec_3_3_a_foreign_owner_is_named_with_the_user_and_ranks_below_the_kind_and_above_the_mode_runtime_directory_is_private_or_refused()
     {
        let foreign_and_loose = EntryFacts {
            kind: EntryKind::Directory,
            owner_user_id: 0,
            permission_bits: 0o777,
        };

        assert_eq!(
            directory_finding(foreign_and_loose, THE_USER),
            Some(DirectoryFinding::Untrusted(
                UntrustedEntry::OwnedByAnotherUser {
                    owner: 0,
                    user: THE_USER
                }
            ))
        );
        assert_eq!(
            directory_finding(
                EntryFacts {
                    kind: EntryKind::SymbolicLink,
                    ..foreign_and_loose
                },
                THE_USER
            ),
            Some(DirectoryFinding::Untrusted(UntrustedEntry::SymbolicLink))
        );
        assert_eq!(
            DirectoryFinding::Untrusted(UntrustedEntry::OwnedByAnotherUser {
                owner: 0,
                user: 1000
            })
            .to_string(),
            "owned by user 0, not by user 1000"
        );
    }

    #[test]
    fn a_directory_open_beyond_its_owner_is_refused_with_the_command_that_closes_it_and_no_other_directory_is()
     {
        const CLOSES_IT: &str = r"run `chmod 700 '/ana'\''s data'`";
        for facts in every_entry_around_the_user() {
            let Err(refused) = require_private_directory(THE_USER, Path::new("/ana's data"), facts)
            else {
                continue;
            };
            let its_mode_alone_refuses_it =
                facts.kind == EntryKind::Directory && facts.owner_user_id == THE_USER;
            assert_eq!(
                refused.to_string().ends_with(CLOSES_IT),
                its_mode_alone_refuses_it,
                "{facts:?}: {refused}"
            );
        }
    }

    #[test]
    fn private_directories_are_private_or_refused_a_directory_made_with_its_missing_parents_is_private_to_the_user()
     {
        let directory = scratch_directory("create-private");
        let created = directory.join("missing").join("created");

        create_private_directory(this_user(), &created).unwrap();

        assert_eq!(mode_of(&created), OWNER_ONLY_DIRECTORY_MODE);
        crate::remove_scratch::remove_scratch(&directory).unwrap();
    }

    #[test]
    fn private_directories_are_private_or_refused_an_existing_private_directory_is_used_as_it_stands()
     {
        let directory = scratch_directory("create-existing-private");
        let existing = directory.join("existing");
        fs::create_dir(&existing).unwrap();
        fs::set_permissions(&existing, Permissions::from_mode(OWNER_ONLY_DIRECTORY_MODE)).unwrap();

        create_private_directory(this_user(), &existing).unwrap();

        assert_eq!(mode_of(&existing), OWNER_ONLY_DIRECTORY_MODE);
        crate::remove_scratch::remove_scratch(&directory).unwrap();
    }

    #[test]
    fn private_directories_are_private_or_refused_an_existing_loose_or_foreign_directory_is_refused_and_left_as_it_stands()
     {
        let directory = scratch_directory("create-existing-loose");
        let loose = directory.join("loose");
        fs::create_dir(&loose).unwrap();
        fs::set_permissions(&loose, Permissions::from_mode(LOOSE_DIRECTORY_MODE)).unwrap();
        let another_user_id = this_user().wrapping_add(1);

        let loose_failure = create_private_directory(this_user(), &loose).unwrap_err();
        let foreign_failure = create_private_directory(another_user_id, &loose).unwrap_err();

        assert_eq!(
            refusal_inside(&loose_failure).found,
            DirectoryFinding::GrantsAccessBeyondOwner {
                permission_bits: LOOSE_DIRECTORY_MODE
            }
        );
        assert_eq!(
            refusal_inside(&foreign_failure).found,
            DirectoryFinding::Untrusted(UntrustedEntry::OwnedByAnotherUser {
                owner: this_user(),
                user: another_user_id
            })
        );
        assert_eq!(mode_of(&loose), LOOSE_DIRECTORY_MODE);
        crate::remove_scratch::remove_scratch(&directory).unwrap();
    }

    #[test]
    fn private_directories_are_private_or_refused_a_mode_is_never_set_through_a_symbolic_link() {
        let directory = scratch_directory("mode-through-link");
        for loose_mode in every_loose_directory_mode() {
            let target = directory.join(format!("target-{loose_mode:04o}"));
            let named = directory.join(format!("named-{loose_mode:04o}"));
            fs::create_dir(&target).unwrap();
            fs::set_permissions(&target, Permissions::from_mode(loose_mode)).unwrap();
            symlink(&target, &named).unwrap();

            let failure = make_directory_private_opened_by(this_user(), &named, |path: &Path| {
                File::open(path)
            })
            .unwrap_err();

            assert_eq!(
                refusal_inside(&failure).found,
                DirectoryFinding::Untrusted(UntrustedEntry::SymbolicLink),
                "mode {loose_mode:04o}"
            );
            assert_eq!(mode_of(&target), loose_mode, "mode {loose_mode:04o}");
        }
        crate::remove_scratch::remove_scratch(&directory).unwrap();
    }

    #[test]
    fn private_directories_are_private_or_refused_a_mode_is_never_set_on_a_directory_swapped_in_after_the_inspection()
     {
        let directory = scratch_directory("mode-on-swapped");
        for loose_mode in every_loose_directory_mode() {
            let inspected = directory.join(format!("inspected-{loose_mode:04o}"));
            let swapped_in = directory.join(format!("swapped-in-{loose_mode:04o}"));
            fs::create_dir(&inspected).unwrap();
            fs::create_dir(&swapped_in).unwrap();
            fs::set_permissions(
                &inspected,
                Permissions::from_mode(OWNER_ONLY_DIRECTORY_MODE),
            )
            .unwrap();
            fs::set_permissions(&swapped_in, Permissions::from_mode(loose_mode)).unwrap();

            let failure =
                make_directory_private_opened_by(this_user(), &inspected, |_inspected: &Path| {
                    File::open(&swapped_in)
                })
                .unwrap_err();

            assert_eq!(
                refusal_inside(&failure).found,
                DirectoryFinding::Untrusted(UntrustedEntry::ReplacedWhileOpened),
                "mode {loose_mode:04o}"
            );
            assert_eq!(mode_of(&swapped_in), loose_mode, "mode {loose_mode:04o}");
        }
        crate::remove_scratch::remove_scratch(&directory).unwrap();
    }

    #[test]
    fn private_directories_are_private_or_refused_a_directory_made_unreadable_by_the_umask_is_still_made_private()
     {
        let directory = scratch_directory("unreadable-made-private");
        let unreadable = directory.join("unreadable");
        fs::create_dir(&unreadable).unwrap();
        fs::set_permissions(
            &unreadable,
            Permissions::from_mode(OWNER_WRITE_AND_SEARCH_ONLY_MODE),
        )
        .unwrap();

        make_directory_private_opened_by(this_user(), &unreadable, |path: &Path| File::open(path))
            .unwrap();

        assert_eq!(mode_of(&unreadable), OWNER_ONLY_DIRECTORY_MODE);
        crate::remove_scratch::remove_scratch(&directory).unwrap();
    }

    #[test]
    fn private_directories_are_private_or_refused_a_mode_is_never_set_through_a_symbolic_link_when_the_open_is_denied()
     {
        let directory = scratch_directory("denied-open-link");
        for loose_mode in every_loose_directory_mode() {
            let target = directory.join(format!("target-{loose_mode:04o}"));
            let named = directory.join(format!("named-{loose_mode:04o}"));
            fs::create_dir(&target).unwrap();
            fs::set_permissions(&target, Permissions::from_mode(loose_mode)).unwrap();
            symlink(&target, &named).unwrap();

            let failure = make_directory_private_opened_by(this_user(), &named, |_named: &Path| {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            })
            .unwrap_err();

            assert_eq!(
                refusal_inside(&failure).found,
                DirectoryFinding::Untrusted(UntrustedEntry::SymbolicLink),
                "mode {loose_mode:04o}"
            );
            assert_eq!(mode_of(&target), loose_mode, "mode {loose_mode:04o}");
        }
        crate::remove_scratch::remove_scratch(&directory).unwrap();
    }
}
