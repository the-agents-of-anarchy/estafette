//! Where the keeper writes: how keepers that share a disk stay out of each other's way, each waiting for the lock on the one directory it writes in.

use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use estafette::dirs::{
    DirectoryFilesystem, OperatingSystemFilesystem, UnwritableBase, UnwritableBases,
};
use estafette::handle::Handle;
use estafette::network_told::NetworkTold;
use iroh::PublicKey;

use crate::doctor::KeptCardsSeen;
use crate::free_directory::{
    DirectoryWanted, FreeDirectory, LockedDirectory, Locking, make_private_directory,
};
use crate::kept_directories::{EVERY_BASE_NEEDED, KeptDirectories, UnwritableKeptBases};
use crate::kept_here::{NetworkFound, WorkedOn};
use crate::members::Members;
use crate::met::MetMembers;
use crate::network_commands::{
    Failure, JudgedCommand, NetworkToServeError, create_network_unless_another_session_does,
    network_of_this_machine, owner_key, refuse_a_link_to_nothing, write_first_file_of_network,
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

/// The networks' directory, in which a network of a new name gets its files.
struct NetworksDirectory<'machine> {
    path: PathBuf,
    directories: &'machine KeptDirectories,
    /// What a base that the disk does not take does to the making.
    unwritable: UnwritableKeptBases,
}

impl<'machine> NetworksDirectory<'machine> {
    /// That of the directories, each base before it made or done without as is said.
    fn of(directories: &'machine KeptDirectories, unwritable: UnwritableKeptBases) -> Self {
        Self {
            path: directories.networks_directory(),
            directories,
            unwritable,
        }
    }
}

impl DirectoryWanted for NetworksDirectory<'_> {
    fn path(&self) -> &Path {
        &self.path
    }

    fn make(&self, filesystem: &impl DirectoryFilesystem) -> Result<(), Refusal> {
        self.directories
            .make_bases_where_writable(filesystem, self.unwritable)?;
        make_private_directory(&self.path, filesystem)
    }

    fn takes_no_file(&self, source: io::Error) -> Refusal {
        Refusal::NetworksUnwritable {
            directory: self.path.clone(),
            source,
        }
    }
}

/// The directory of a network's members, in which the one of the name gets its card and its key.
struct CardsDirectory<'member> {
    path: PathBuf,
    members: &'member Members,
    name: &'member Handle,
}

impl DirectoryWanted for CardsDirectory<'_> {
    fn path(&self) -> &Path {
        &self.path
    }

    fn make(&self, filesystem: &impl DirectoryFilesystem) -> Result<(), Refusal> {
        Ok(self.members.make_directory(self.name, filesystem)?)
    }

    fn takes_no_file(&self, source: io::Error) -> Refusal {
        self.members.untaken(self.name, source).into()
    }
}

/// The directory of the members met, in which those of a network have one file.
struct MetDirectory<'machine> {
    path: PathBuf,
    file: &'machine Path,
    directories: &'machine KeptDirectories,
}

impl DirectoryWanted for MetDirectory<'_> {
    fn path(&self) -> &Path {
        &self.path
    }

    fn make(&self, filesystem: &impl DirectoryFilesystem) -> Result<(), Refusal> {
        self.directories
            .make_bases_where_writable(filesystem, WITHOUT_ANY_BASE)?;
        make_private_directory(&self.path, filesystem)
    }

    fn takes_no_file(&self, source: io::Error) -> Refusal {
        Refusal::CardsUnwritten {
            path: self.file.to_owned(),
            source,
        }
    }
}

/// The one place where the member of a name is made: the cards of a settled network, in whose directory no other keeper writes meanwhile.
pub struct PlaceForAMember<'name> {
    name: &'name Handle,
    members: Members,
    alone: LockedDirectory,
}

impl<'name> PlaceForAMember<'name> {
    /// Looks for all that the member and, where none is here, the network need of the disk, and then alone makes the network and the cards' directory; where another network came meanwhile, the member is made in that one.
    pub fn on(
        worked_on: &WorkedOn,
        name: &'name Handle,
        machine: &Machine,
    ) -> Result<Self, Refusal> {
        let members = members_of(worked_on.network(), machine);
        let cards = FreeDirectory::looked_for(
            CardsDirectory {
                path: members.directory(),
                members: &members,
                name,
            },
            machine.filesystem,
            machine.locking,
            || Ok(members.require_name_is_free(name)?),
        )?;
        if matches!(worked_on, WorkedOn::NoneYet) {
            let network = FirstNetwork::looked_for(machine, machine.locking)?.made()?;
            if network != worked_on.network() {
                drop(cards);
                return Self::on(&WorkedOn::Standing(network), name, machine);
            }
        }
        let alone = cards.made()?;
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

/// The network `local` of a machine that has none, which a look found that it can have.
pub struct FirstNetwork<'machine> {
    networks: FreeDirectory<NetworksDirectory<'machine>>,
    machine: &'machine Machine,
}

impl<'machine> FirstNetwork<'machine> {
    /// Refuses the network where the disk takes none or an owner key left alone here is none, and makes nothing.
    pub fn looked_for(machine: &'machine Machine, locking: Locking) -> Result<Self, Refusal> {
        let networks = FreeDirectory::looked_for(
            NetworksDirectory::of(&machine.directories, WITHOUT_A_DATA_BASE),
            machine.filesystem,
            locking,
            || require_a_lone_owner_key_is_one(machine),
        )?;
        Ok(Self { networks, machine })
    }

    /// Makes the network, or tells of the one that came before the lock did.
    pub fn made(self) -> Result<Handle, Refusal> {
        let Self { networks, machine } = self;
        let _alone = networks.made()?;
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
}

/// Refuses what stands as the owner key of the network `local` and is none.
fn require_a_lone_owner_key_is_one(machine: &Machine) -> Result<(), Refusal> {
    match owner_key(
        &Handle::local_network(),
        &machine.directories,
        &machine.filesystem,
    ) {
        Ok(_) | Err(Failure::NoOwnerKey { .. }) => Ok(()),
        Err(refusal) => Err(refusal.into()),
    }
}

/// Merges the handed network with the file of the one worked on, or of one that came before the lock did, writes `local` where none is here, whatever name the text has for it, and refuses a text of another network than one that stands.
pub fn keep_network(
    worked_on: WorkedOn,
    handed: &NetworkTold,
    machine: &Machine,
) -> Result<(), Refusal> {
    let now = (machine.wall_clock)()
        .duration_since(UNIX_EPOCH)
        .map_err(|_before| Refusal::ClockBeforeUnixEpoch)?
        .as_secs();
    let directories = &machine.directories;
    let (standing, _alone) = match worked_on {
        WorkedOn::Standing(network) => (
            Some(network),
            LockedDirectory::of_a_private_one(
                &directories.networks_directory(),
                machine.filesystem,
                machine.locking,
            )?,
        ),
        WorkedOn::InvitedOnly(invited) => return Err(Refusal::InvitedAndNotHere(invited)),
        WorkedOn::NoneYet => {
            let alone = FreeDirectory::looked_for(
                NetworksDirectory::of(directories, WITHOUT_A_DATA_BASE),
                machine.filesystem,
                machine.locking,
                || Ok(()),
            )?
            .made()?;
            (
                network_of_this_machine(directories, &machine.filesystem)?,
                alone,
            )
        }
    };
    let file_name = standing.clone().unwrap_or_else(Handle::local_network);
    refuse_a_link_to_nothing(
        &directories.network_config_file(&file_name),
        &machine.filesystem,
    )?;
    let network = match standing {
        Some(network) if handed.name.as_ref().is_some_and(|told| *told != network) => {
            return Err(Refusal::OfAnotherNetwork(network));
        }
        Some(network) => network,
        None => Handle::local_network(),
    };
    let file = directories.network_config_file(&network);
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
    let _alone = FreeDirectory::looked_for(
        MetDirectory {
            path: machine.directories.met_directory(),
            file: &file,
            directories: &machine.directories,
        },
        machine.filesystem,
        machine.locking,
        || lines_kept_in(&file, machine.open).map(drop),
    )?
    .made()?;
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

/// Waits until no keeper writes a network's file, for a command that writes one, the directory being made for a network that is new here, and for none where the command writes none or needs a file whose directory does not stand.
pub fn networks_alone_for(
    command: &JudgedCommand<'_>,
    directories: &KeptDirectories,
    filesystem: OperatingSystemFilesystem,
    locking: Locking,
) -> Result<Option<LockedDirectory>, Refusal> {
    match command {
        JudgedCommand::Create(_) | JudgedCommand::Join(_) => FreeDirectory::looked_for(
            NetworksDirectory::of(directories, EVERY_BASE_NEEDED),
            filesystem,
            locking,
            || Ok(()),
        )?
        .made()
        .map(Some),
        JudgedCommand::AddHost { .. } | JudgedCommand::PrepareHost { .. } => {
            LockedDirectory::if_it_stands(&directories.networks_directory(), locking)
        }
        JudgedCommand::ShowInvitation { .. }
        | JudgedCommand::ShowOwnerKey { .. }
        | JudgedCommand::Certify { .. } => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::ffi::OsString;
    use std::fs::{File, TryLockError};
    use std::sync::Arc;
    use std::time::{Duration, SystemTime};

    use crate::kept_here::NetworkNamed;
    use crate::network_commands::{NetworkCommand, directories_of_typed};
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
        let first = FirstNetwork::looked_for(&scratch.machine, LOCKS_OF_THE_SYSTEM);
        assert!(first.and_then(FirstNetwork::made).is_ok());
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
    fn a_text_is_kept_by_no_clock_before_the_unix_epoch_and_no_directory_is_made_for_it() {
        let elsewhere = ScratchMachine::empty("ek-clock-from");
        let (made, told) = elsewhere.answered(&Errand::Work(Work::Network));
        assert!(made.is_ok());
        let handed = NetworkTold::of_text(Path::new("a test's network"), &told).unwrap();
        let mut scratch = ScratchMachine::empty("ek-clock");
        scratch.machine.wall_clock = || UNIX_EPOCH - Duration::from_secs(1);

        let (kept, _printed) = scratch.answered(&Errand::Work(Work::KeepNetwork(handed)));

        assert!(kept.is_err_and(|refusal| matches!(refusal, Refusal::ClockBeforeUnixEpoch)));
        assert!(!scratch.machine.directories.networks_directory().exists());
    }

    #[test]
    fn a_first_network_is_typed_under_the_lock_though_the_directory_of_the_networks_is_missing() {
        let home = fresh_root_for_a_socket("ek-first").unwrap();
        let filesystem = OperatingSystemFilesystem::of_this_process().unwrap();
        let directories = directories_of_typed(environment_of(&home), &filesystem).unwrap();
        let create = NetworkCommand::Create {
            network: Handle::local_network(),
        };

        let judged = JudgedCommand::of(&create, &directories, &filesystem).unwrap();

        let alone = networks_alone_for(&judged, &directories, filesystem, LOCKS_OF_THE_SYSTEM);

        assert!(alone.is_ok_and(|alone| {
            let beside = File::open(directories.networks_directory()).unwrap();
            matches!(beside.try_lock(), Err(TryLockError::WouldBlock)) && alone.is_some()
        }));
        remove_scratch(&home).unwrap();
    }
}
