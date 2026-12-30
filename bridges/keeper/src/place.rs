//! Where the keeper writes: how keepers that share a disk stay out of each other's way, each waiting for the lock on the one directory it writes in.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use estafette::dirs::{
    DirectoriesError, DirectoryFilesystem, OperatingSystemFilesystem, UnwritableBase,
    UnwritableBases,
};
use estafette::handle::Handle;
use estafette::network_told::NetworkTold;
use iroh::PublicKey;

use crate::disk_look::LookingAlone;
use crate::doctor::KeptCardsSeen;
use crate::kept_directories::{EVERY_BASE_NEEDED, KeptDirectories, UnwritableKeptBases};
use crate::kept_here::{NetworkFound, WorkedOn};
use crate::members::Members;
use crate::met::MetMembers;
use crate::network_commands::{
    Failure, NetworkCommand, NetworkToServeError, create_network_unless_another_session_does,
    network_of_this_machine, network_to_join, owner_key, refuse_standing_network,
    write_first_file_of_network,
};
use crate::network_file::{COMMAND_LOCK_WAIT, NetworkFileError, rewrite};
use crate::refusal::Refusal;
use crate::verbs::{Machine, lines_kept_in};

/// What a disk that takes no configuration or no data does to the keeping of the members met: the directory that is needed tells of itself.
const WITHOUT_ANY_BASE: UnwritableKeptBases = UnwritableKeptBases {
    config: UnwritableBase::IsDoneWithout,
    shared: DATA_IS_DONE_WITHOUT,
};
/// What such a disk does to the keeping of a network's file.
pub const WITHOUT_A_DATA_BASE: UnwritableKeptBases = UnwritableKeptBases {
    config: UnwritableBase::EndsTheCommand,
    shared: DATA_IS_DONE_WITHOUT,
};
/// What a disk that takes no data does to the directories that the keeper shares with estafette.
const DATA_IS_DONE_WITHOUT: UnwritableBases = UnwritableBases {
    data: UnwritableBase::IsDoneWithout,
    runtime: UnwritableBase::EndsTheCommand,
};

/// How a directory is locked, made at the edge of the program.
#[derive(Clone, Copy)]
pub struct Locking {
    pub open: fn(&Path) -> io::Result<File>,
    /// Waits until nobody else holds the lock, or tells that the file system gives none.
    pub lock: fn(&File) -> io::Result<()>,
}

/// A directory that no other keeper writes in while the value lives.
pub struct LockedDirectory {
    _locked: File,
}

impl LockedDirectory {
    /// Waits for the lock on the directory, which stands.
    fn of(directory: &Path, locking: Locking) -> Result<Self, Refusal> {
        Self::once_opened(directory, (locking.open)(directory), locking)
    }

    /// Waits for the lock on the directory, none where it does not stand, and makes nothing.
    fn if_it_stands(directory: &Path, locking: Locking) -> Result<Option<Self>, Refusal> {
        match (locking.open)(directory) {
            Err(absent) if absent.kind() == io::ErrorKind::NotFound => Ok(None),
            opened => Self::once_opened(directory, opened, locking).map(Some),
        }
    }

    /// Waits for the lock on the directory that was opened, or says why it was not.
    fn once_opened(
        directory: &Path,
        opened: io::Result<File>,
        locking: Locking,
    ) -> Result<Self, Refusal> {
        let path = directory.to_owned();
        let opened = match opened {
            Ok(opened) => opened,
            Err(source) => return Err(Refusal::DirectoryUnopened { path, source }),
        };
        match (locking.lock)(&opened) {
            Ok(()) => Ok(Self { _locked: opened }),
            Err(source) => Err(Refusal::DirectoryUnlocked { path, source }),
        }
    }
}

/// A directory in which the keeper is about to write a file, with the bases that are made before it.
struct PlaceForAFile<'machine> {
    file: PathBuf,
    /// How the file is refused that the directory does not take.
    file_untaken: fn(PathBuf, io::Error) -> Refusal,
    directory: PathBuf,
    directories: &'machine KeptDirectories,
    filesystem: OperatingSystemFilesystem,
    unwritable: UnwritableKeptBases,
}

impl<'machine> PlaceForAFile<'machine> {
    /// The place among the networks for the file that is the first to be written of one.
    fn among_the_networks(
        file: PathBuf,
        directories: &'machine KeptDirectories,
        filesystem: OperatingSystemFilesystem,
        unwritable: UnwritableKeptBases,
    ) -> Self {
        Self {
            file,
            file_untaken: |path, source| Failure::Io { path, source }.into(),
            directory: directories.networks_directory(),
            directories,
            filesystem,
            unwritable,
        }
    }

    /// Refuses the directories and the file that the disk does not take, and makes nothing.
    fn require_can_be_made(&self) -> Result<(), Refusal> {
        let looking = LookingAlone(self.filesystem);
        self.make_directories(&looking)?;
        looking
            .require_file_is_taken(&self.file)
            .map_err(|source| (self.file_untaken)(self.file.clone(), source))
    }

    /// Makes the directories that are missing, once a look found that the disk takes them all and the file, and waits for the lock on the last.
    fn made(&self, locking: Locking) -> Result<LockedDirectory, Refusal> {
        self.require_can_be_made()?;
        self.make_directories(&self.filesystem)?;
        LockedDirectory::of(&self.directory, locking)
    }

    /// Has the filesystem make the bases and the directory, each private to the user.
    fn make_directories(&self, filesystem: &impl DirectoryFilesystem) -> Result<(), Refusal> {
        self.directories
            .make_bases_where_writable(filesystem, self.unwritable)?;
        make_private_directory(&self.directory, filesystem)
    }
}

/// Has the filesystem make the directory private to the user where it is missing, or refuse one that is not.
fn make_private_directory(
    directory: &Path,
    filesystem: &impl DirectoryFilesystem,
) -> Result<(), Refusal> {
    Ok(filesystem
        .create_private_directory(directory)
        .map_err(|source| DirectoriesError::CreationFailed {
            path: directory.to_owned(),
            source,
        })?)
}

/// The one place where the member of a name is made: the cards of a settled network, in whose directory no other keeper writes meanwhile.
pub struct PlaceForAMember<'name> {
    name: &'name Handle,
    members: Members,
    alone: LockedDirectory,
}

impl<'name> PlaceForAMember<'name> {
    /// Refuses first what the disk does not take, so that nothing is left of a member that is not made, then makes the cards' directory and the network where none is here, and waits for the lock last.
    pub fn on(
        worked_on: WorkedOn,
        name: &'name Handle,
        machine: &Machine,
    ) -> Result<Self, Refusal> {
        let members = members_of(worked_on.network(), machine);
        members.require_can_be_made(name)?;
        if matches!(worked_on, WorkedOn::NoneYet) {
            require_first_network_can_be_made(machine)?;
        }
        members.directory_made(name)?;
        let network = match worked_on {
            WorkedOn::Standing(network) => network,
            WorkedOn::InvitedOnly(invited) => invited.network,
            WorkedOn::NoneYet => network_made(machine)?,
        };
        let members = members_of(network, machine);
        let alone = LockedDirectory::of(&members.directory_made(name)?, machine.locking)?;
        Ok(Self {
            name,
            members,
            alone,
        })
    }

    /// Makes the member and lets the lock go, giving back its public key and the files that keep it.
    pub fn made(self) -> Result<(PublicKey, Members), Refusal> {
        let public_key = self.members.made(self.name, &self.alone)?;
        Ok((public_key, self.members))
    }
}

/// The members kept in the network.
pub fn members_of(network: Handle, machine: &Machine) -> Members {
    Members::of(
        network,
        machine.directories.clone(),
        machine.filesystem,
        &machine.fill_seed,
    )
}

/// The network `local`, made here, or the one that came before the lock did.
pub fn network_made(machine: &Machine) -> Result<Handle, Refusal> {
    require_first_network_can_be_made(machine)?;
    let _alone = place_for_the_first_network(machine).made(machine.locking)?;
    if let Some(came) = network_of_this_machine(&machine.directories, &machine.filesystem)? {
        return Ok(came);
    }
    let network = Handle::local_network();
    create_network_unless_another_session_does(
        &network,
        &machine.directories,
        &machine.filesystem,
        |seed| (machine.fill_seed)(seed),
    )
    .map_err(NetworkToServeError::from)?;
    Ok(network)
}

/// Refuses the network `local` where the disk takes none or an owner key left alone here is none, and makes nothing.
pub fn require_first_network_can_be_made(machine: &Machine) -> Result<(), Refusal> {
    place_for_the_first_network(machine).require_can_be_made()?;
    match owner_key(
        &Handle::local_network(),
        &machine.directories,
        &machine.filesystem,
    ) {
        Ok(_) | Err(Failure::NoOwnerKey { .. }) => Ok(()),
        Err(refusal) => Err(refusal.into()),
    }
}

/// The place for the network `local`, whose owner key is written first.
fn place_for_the_first_network(machine: &Machine) -> PlaceForAFile<'_> {
    let directories = &machine.directories;
    PlaceForAFile::among_the_networks(
        directories.owner_key_file(&Handle::local_network()),
        directories,
        machine.filesystem,
        WITHOUT_A_DATA_BASE,
    )
}

/// Merges the handed network with the file of the one worked on, or of one that came before the lock did, writes `local` where none is here, whatever name the text has for it, and refuses a text of another network than one that stands.
pub fn keep_network(
    worked_on: WorkedOn,
    handed: &NetworkTold,
    machine: &Machine,
) -> Result<(), Refusal> {
    let directories = &machine.directories;
    let (standing, _alone) = match worked_on {
        WorkedOn::Standing(network) => {
            let networks = directories.networks_directory();
            make_private_directory(&networks, &machine.filesystem)?;
            (
                Some(network),
                LockedDirectory::of(&networks, machine.locking)?,
            )
        }
        WorkedOn::InvitedOnly(invited) => return Err(Refusal::InvitedAndNotHere(invited)),
        WorkedOn::NoneYet => {
            let alone = PlaceForAFile::among_the_networks(
                directories.network_config_file(&Handle::local_network()),
                directories,
                machine.filesystem,
                WITHOUT_A_DATA_BASE,
            )
            .made(machine.locking)?;
            (
                network_of_this_machine(directories, &machine.filesystem)?,
                alone,
            )
        }
    };
    let network = match standing {
        Some(network) if handed.name.as_ref().is_some_and(|told| *told != network) => {
            return Err(Refusal::OfAnotherNetwork(network));
        }
        Some(network) => network,
        None => Handle::local_network(),
    };
    let file = directories.network_config_file(&network);
    let now = (machine.wall_clock)()
        .duration_since(UNIX_EPOCH)
        .map_err(|_before| Refusal::ClockBeforeUnixEpoch)?
        .as_secs();
    #[expect(
        clippy::disallowed_methods,
        reason = "this is the one place where a network's file is written, by the files handed in"
    )]
    let merged = rewrite(
        &handed.config,
        &machine.filesystem,
        &file,
        now,
        COMMAND_LOCK_WAIT,
    );
    match merged {
        Ok(_merged) => Ok(()),
        Err(NetworkFileError::FileOfAnotherNetwork { .. }) => {
            Err(Refusal::OfAnotherNetwork(network))
        }
        Err(NetworkFileError::FileGone { .. }) => Ok(write_first_file_of_network(
            &network,
            &handed.config,
            &file,
            now,
            &machine.filesystem,
        )?),
        Err(refusal) => Err(refusal.into()),
    }
}

/// Lays the handed members beside those met on the network, in a file that takes the place of the one before whole.
pub fn keep_cards(network: &Handle, handed: &MetMembers, machine: &Machine) -> Result<(), Refusal> {
    let file = machine.directories.met_members_file(network);
    let _alone = PlaceForAFile {
        file: file.clone(),
        file_untaken: |path, source| Refusal::CardsUnwritten { path, source },
        directory: machine.directories.met_directory(),
        directories: &machine.directories,
        filesystem: machine.filesystem,
        unwritable: WITHOUT_ANY_BASE,
    }
    .made(machine.locking)?;
    let members = lines_kept_in(&file, machine.open)?.members.with(handed);
    (machine.replace_whole)(&file, &members.text())
        .map_err(|source| Refusal::CardsUnwritten { path: file, source })
}

/// What the cards directory of the network found holds while no other keeper writes there, one that cannot be opened or locked being looked at all the same, for the checks to tell of it.
pub fn cards_seen_alone<'found>(
    found: &'found NetworkFound,
    machine: &Machine,
) -> KeptCardsSeen<'found> {
    let directory = machine.directories.cards_directory(&found.network());
    loop {
        let waited = LockedDirectory::if_it_stands(&directory, machine.locking);
        let lock_not_given = waited
            .as_ref()
            .err()
            .filter(|refusal| matches!(refusal, Refusal::DirectoryUnlocked { .. }))
            .map(ToString::to_string);
        let seen = KeptCardsSeen::of(
            found,
            lock_not_given,
            &machine.directories,
            &machine.filesystem,
            &*machine.fill_seed,
        );
        let came_meanwhile =
            matches!(waited, Ok(None)) && (machine.locking.open)(&directory).is_ok();
        if !came_meanwhile {
            return seen;
        }
    }
}

/// Waits until no keeper writes a network's file, for a command that writes one, and for none where the command writes none or needs a file whose directory does not stand; a network that cannot be made or joined is refused before any directory is made for it.
pub fn networks_alone_for(
    command: &NetworkCommand,
    directories: &KeptDirectories,
    filesystem: OperatingSystemFilesystem,
    locking: Locking,
) -> Result<Option<LockedDirectory>, Refusal> {
    let first_written = match command {
        NetworkCommand::Create { network } => {
            refuse_standing_network(network, directories, &filesystem)?;
            directories.owner_key_file(network)
        }
        NetworkCommand::Join { invitation } => {
            network_to_join(invitation, directories, &filesystem)?.config_file
        }
        NetworkCommand::AddHost { .. } | NetworkCommand::PrepareHost { .. } => {
            return LockedDirectory::if_it_stands(&directories.networks_directory(), locking);
        }
        NetworkCommand::ShowInvitation { .. }
        | NetworkCommand::ShowOwnerKey { .. }
        | NetworkCommand::Certify { .. } => return Ok(None),
    };
    PlaceForAFile::among_the_networks(first_written, directories, filesystem, EVERY_BASE_NEEDED)
        .made(locking)
        .map(Some)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::ffi::OsString;
    use std::fs::TryLockError;
    use std::sync::Arc;
    use std::time::SystemTime;

    use crate::kept_here::NetworkNamed;
    use crate::network_commands::directories_of_typed;
    use crate::sidecar::create_card;
    use estafette::clock::RuntimeClock;
    use estafette::crypto::KEY_LEN;
    use estafette::event::ExitStatus;
    use estafette_private_entry::write_atomically;
    use estafette_trace::{HOME_VARIABLE, RUNTIME_DIRECTORY_VARIABLE, Variable};
    use tokio::runtime::Builder;

    use super::*;
    use crate::fresh_root_for_a_socket::fresh_root_for_a_socket;
    use crate::met::LinesRead;
    use crate::remove_scratch::remove_scratch;
    use crate::verbs::{Answered, Errand, Work, answer};

    const LOCKS_OF_THE_SYSTEM: Locking = Locking {
        open: |directory| File::open(directory),
        lock: File::lock,
    };
    const NO_LOCKS: Locking = Locking {
        open: |directory| File::open(directory),
        lock: |_opened| Err(io::ErrorKind::Unsupported.into()),
    };
    /// The seed of every key that a test's machine makes.
    const SEED: [u8; KEY_LEN] = [7; KEY_LEN];

    /// What `HOME` and the runtime directory are where the home is all that the environment names.
    fn environment_of(home: &Path) -> impl Fn(Variable) -> Option<OsString> {
        |variable| {
            [HOME_VARIABLE, RUNTIME_DIRECTORY_VARIABLE]
                .contains(&variable)
                .then(|| home.into())
        }
    }

    /// A machine whose files stand under a home of its own, removed when dropped.
    struct ScratchMachine {
        home: PathBuf,
        machine: Machine,
    }

    impl Drop for ScratchMachine {
        fn drop(&mut self) {
            let removed = remove_scratch(&self.home);
            assert!(removed.is_ok() || std::thread::panicking(), "{removed:?}");
        }
    }

    impl ScratchMachine {
        fn empty(tag: &str) -> Self {
            let home = fresh_root_for_a_socket(tag).unwrap();
            let filesystem = OperatingSystemFilesystem::of_this_process().unwrap();
            let machine = Machine {
                filesystem,
                open: |path| File::open(path),
                replace_whole: write_atomically,
                locking: LOCKS_OF_THE_SYSTEM,
                directories: directories_of_typed(environment_of(&home), &filesystem).unwrap(),
                named: NetworkNamed::in_environment(None, environment_of(&home)).unwrap(),
                fill_seed: Arc::new(|seed| *seed = SEED),
                wall_clock: SystemTime::now,
                clock: RuntimeClock,
                runtime: Builder::new_current_thread().enable_time().build().unwrap(),
            };
            Self { home, machine }
        }

        /// The end of the errand and what it printed.
        fn answered(&self, errand: &Errand) -> (Result<Answered, Refusal>, String) {
            let mut printed = Vec::new();
            let ended = answer(
                errand,
                &self.machine,
                &mut io::empty(),
                &mut printed,
                &mut io::sink(),
            );
            (ended, String::from_utf8(printed).unwrap())
        }

        /// The path of each file under the home.
        fn files(&self) -> Vec<PathBuf> {
            let mut unread = vec![self.home.clone()];
            let mut files = Vec::new();
            while let Some(directory) = unread.pop() {
                for entry in std::fs::read_dir(directory).unwrap() {
                    let path = entry.unwrap().path();
                    if path.is_dir() {
                        unread.push(path);
                    } else {
                        files.push(path);
                    }
                }
            }
            files.sort();
            files
        }
    }

    /// Whether the doctor checked the files and found what the status says.
    fn checked_with(ended: &Result<Answered, Refusal>, found: ExitStatus) -> bool {
        matches!(ended, Ok(Answered::FilesChecked { status, .. }) if *status == found)
    }

    fn anna() -> Handle {
        "anna".parse().unwrap()
    }

    thread_local! {
        /// How many times this test's doctor opened the cards' directory.
        static OPENED: Cell<u32> = const { Cell::new(0) };
    }

    /// Makes the cards' directory with a whole member in it.
    fn make_anna_in(directory: &Path) {
        let filesystem = OperatingSystemFilesystem::of_this_process().unwrap();
        filesystem.create_private_directory(directory).unwrap();
        let [card, key] = ["anna.yaml", "anna.key"].map(|file| directory.join(file));
        create_card(&card, &key, &anna(), SEED).unwrap();
    }

    /// Finds no cards' directory at first, and at the second try one that a creation made meanwhile with its member.
    fn opened_once_a_creation_came(directory: &Path) -> io::Result<File> {
        let opened_before = OPENED.replace(OPENED.get().saturating_add(1));
        if opened_before == 0 {
            return Err(io::ErrorKind::NotFound.into());
        }
        if opened_before == 1 {
            make_anna_in(directory);
        }
        File::open(directory)
    }

    #[test]
    fn the_doctor_looks_again_where_the_cards_directory_came_during_its_look() {
        let mut scratch = ScratchMachine::empty("ek-came");
        scratch.machine.locking.open = opened_once_a_creation_came;

        let (ended, lines) = scratch.answered(&Errand::Doctor);

        assert!(checked_with(&ended, ExitStatus::Success));
        assert!(lines.contains("cards\tpass\tcards valid: 1\n"), "{lines}");
    }

    #[test]
    fn a_lock_that_the_file_system_does_not_give_costs_the_doctor_one_failed_line_and_no_other() {
        let mut scratch = ScratchMachine::empty("ek-no-locks-doctor");
        let (made, _key) = scratch.answered(&Errand::Work(Work::Create(anna())));
        assert!(made.is_ok());
        let (_ended, lines_under_the_lock) = scratch.answered(&Errand::Doctor);
        scratch.machine.locking = NO_LOCKS;

        let (ended, lines) = scratch.answered(&Errand::Doctor);

        assert!(checked_with(&ended, ExitStatus::DoctorFoundFailedCheck));
        let (of_the_lock, others): (Vec<_>, Vec<_>) = lines
            .lines()
            .partition(|line| line.starts_with("cards-lock\t"));
        assert_eq!(others, lines_under_the_lock.lines().collect::<Vec<_>>());
        let cards = scratch
            .machine
            .directories
            .cards_directory(&Handle::local_network());
        let [line] = of_the_lock[..] else {
            panic!("{lines}");
        };
        assert!(
            line.starts_with(&format!(
                "cards-lock\tfail\tcannot lock {}: unsupported, so no member can be made there: ",
                cards.display()
            )),
            "{line}"
        );
    }

    #[test]
    fn a_verb_that_writes_is_refused_where_the_file_system_gives_no_lock_and_writes_nothing() {
        let mut scratch = ScratchMachine::empty("ek-no-locks");
        let directories = scratch.machine.directories.clone();
        let networks = directories.networks_directory();
        let cards = directories.cards_directory(&Handle::local_network());
        scratch.machine.locking = NO_LOCKS;
        let (of_a_first_member, _printed) = scratch.answered(&Errand::Work(Work::Create(anna())));
        assert!(of_a_first_member.is_err_and(|refusal| {
            refusal.to_string() == format!("cannot lock {}: unsupported", networks.display())
        }));
        assert_eq!(scratch.files(), Vec::<PathBuf>::new());
        scratch.machine.locking = LOCKS_OF_THE_SYSTEM;
        assert!(network_made(&scratch.machine).is_ok());
        let file = directories.network_config_file(&Handle::local_network());
        let handed = NetworkTold::of_text(&file, &std::fs::read_to_string(&file).unwrap()).unwrap();
        scratch.machine.locking = NO_LOCKS;
        let files_before = scratch.files();

        for (work, directory) in [
            (Work::Create(anna()), &cards),
            (Work::NewKey(anna()), &cards),
            (Work::KeepNetwork(handed), &networks),
            (
                Work::KeepCards(LinesRead::of(b"")),
                &directories.met_directory(),
            ),
        ] {
            let (ended, printed) = scratch.answered(&Errand::Work(work));

            assert!(ended.is_err_and(|refusal| {
                refusal.to_string() == format!("cannot lock {}: unsupported", directory.display())
            }));
            assert_eq!(printed, "");
            assert_eq!(scratch.files(), files_before);
        }
    }

    #[test]
    fn a_first_network_is_typed_under_the_lock_though_the_directory_of_the_networks_is_missing() {
        let home = fresh_root_for_a_socket("ek-first").unwrap();
        let filesystem = OperatingSystemFilesystem::of_this_process().unwrap();
        let directories = directories_of_typed(environment_of(&home), &filesystem).unwrap();
        let create = NetworkCommand::Create {
            network: Handle::local_network(),
        };

        let alone = networks_alone_for(&create, &directories, filesystem, LOCKS_OF_THE_SYSTEM);

        assert!(alone.is_ok_and(|alone| {
            let beside = File::open(directories.networks_directory()).unwrap();
            matches!(beside.try_lock(), Err(TryLockError::WouldBlock)) && alone.is_some()
        }));
        remove_scratch(&home).unwrap();
    }
}
