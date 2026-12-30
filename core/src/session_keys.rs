//! The key of a session's member in the four forms it comes in, kept in this machine's card files, kept by a keeper, handed to the process itself or made for this run alone, and the lock by which any of them has one session on this machine.

use std::ffi::OsString;
use std::fmt;
use std::fs::{File, FileTimes, OpenOptions, TryLockError};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, UNIX_EPOCH};

use estafette_private_entry::{OWNER_ONLY_FILE_MODE, remove_file_if_present};
use estafette_trace::{KEY_VARIABLE, MEMBER_KEY_PREFIX, Variable};
use iroh::{PublicKey, SecretKey};
use tokio::task::JoinSet;

use crate::card::PublicMapping;
use crate::card_files::CardFiles;
use crate::cli::handed::handed_text;
use crate::clock::{MonotonicClock, MonotonicTime, paused_for};
use crate::dirs::{Directories, RUNTIME_DIRECTORY_VARIABLE};
use crate::errors::ErrorCode;
use crate::event::RunRecord;
use crate::handle::Handle;
use crate::invite::digits_in_line;
use crate::keeper::{Keeper, KeptMember, KeyHeldByAKeeper};
use crate::keys::{HEX_CHARS_PER_KEY, parse_secret_key, render_key_bytes};
use crate::note::Note;
use crate::program::Program;
use crate::refused_join::{KeyNotHad, NameInUse, RefusedJoin};
use crate::session_start::MemberKeySource;
use crate::sidecar::{HeldSidecar, lock_within_the_retry_window};
use crate::trace::Clock;

/// How often a stopping process looks whether another one lives by its key.
const CLAIM_LOOK_INTERVAL: Duration = Duration::from_millis(100);
/// How many looks in a row find the lock taken before it is a claim, and not a try let go at once.
const LOOKS_THAT_TELL_A_CLAIM: u32 = 2;
/// How often a session uses the file of the lock it holds, which the cleaners of a machine remove once nobody has used it for days.
const LOCK_FILE_USED_EVERY: Duration = Duration::from_hours(1);

/// Where a session gets its member's key.
pub enum SessionKeys {
    /// From the card files of this machine, by the name the session joins under.
    CardFiles(CardFiles),
    /// From what started the process, the same for whatever name the session joins under, beside a keeper where the session names one.
    Handed {
        key: HandedKey,
        keeper: Option<Keeper>,
    },
    /// From the keeper that the session names, by the name the session joins under.
    AtAKeeper(Keeper),
    /// From this run itself, which was handed none and keeps this one nowhere, the same for whatever name the session joins under.
    OfThisRunAlone(SecretKey),
}

impl SessionKeys {
    /// The key of a member that is kept already.
    pub(crate) const fn of_a_kept_member(&self) -> KeyAsked<'_> {
        match self {
            Self::CardFiles(files) => KeyAsked::OfAStandingCard(files),
            Self::Handed { key, .. } => KeyAsked::Handed(key),
            Self::OfThisRunAlone(key) => KeyAsked::MadeByThisRun(key),
            Self::AtAKeeper(keeper) => KeyAsked::AtAKeeper(keeper, KeptMember::Standing),
        }
    }

    /// The key of a member to be made, `ErrorCode::KeyWasHanded` where this session has the one it was handed.
    pub(crate) const fn of_a_new_member(&self) -> Result<KeyAsked<'_>, ErrorCode> {
        match self {
            Self::CardFiles(files) => Ok(KeyAsked::OfANewCard(files)),
            Self::Handed { .. } => Err(ErrorCode::KeyWasHanded),
            Self::AtAKeeper(keeper) => Ok(KeyAsked::AtAKeeper(keeper, KeptMember::New)),
            Self::OfThisRunAlone(key) => Ok(KeyAsked::MadeByThisRun(key)),
        }
    }

    /// Whether another process can have the key of this session's member too, which one session of a machine then lives by at a time.
    const fn can_be_had_by_others(&self) -> bool {
        match self {
            Self::CardFiles(_) | Self::Handed { .. } | Self::AtAKeeper(_) => true,
            Self::OfThisRunAlone(_) => false,
        }
    }

    /// The keeper that the session names, none where it names none.
    pub(crate) fn keeper(&self) -> Option<Keeper> {
        match self {
            Self::Handed { keeper, .. } => keeper.clone(),
            Self::AtAKeeper(keeper) => Some(keeper.clone()),
            Self::CardFiles(_) | Self::OfThisRunAlone(_) => None,
        }
    }

    /// Where the keys of the other members of this machine are read, none where nothing tells of them.
    #[must_use]
    pub fn member_key_source(&self) -> Option<MemberKeySource> {
        match self {
            Self::CardFiles(files) => Some(MemberKeySource::InCardFiles(files.clone())),
            Self::Handed { .. } | Self::AtAKeeper(_) => {
                self.keeper().map(MemberKeySource::AtAKeeper)
            }
            Self::OfThisRunAlone(_) => None,
        }
    }

    /// What becomes of the member when this server is started again, none where it stays the same one.
    pub(crate) const fn after_a_restart(&self) -> Option<Note> {
        match self {
            Self::OfThisRunAlone(_) => Some(Note::AnotherMemberAfterARestart),
            Self::CardFiles(_) | Self::Handed { .. } | Self::AtAKeeper(_) => None,
        }
    }

    /// The way to a name that these keys leave.
    pub(crate) const fn way_to_a_name(&self) -> WayToAName {
        match self {
            Self::CardFiles(_) | Self::AtAKeeper(_) => {
                WayToAName::left_by(KeySource::NotHanded, MembersKept::OnThisMachine)
            }
            Self::Handed {
                keeper: Some(_), ..
            } => WayToAName::left_by(KeySource::Handed, MembersKept::OnThisMachine),
            Self::Handed { keeper: None, .. } => {
                WayToAName::left_by(KeySource::Handed, MembersKept::Nowhere)
            }
            Self::OfThisRunAlone(_) => {
                WayToAName::left_by(KeySource::NotHanded, MembersKept::Nowhere)
            }
        }
    }
}

/// Where the members are kept among whom a session has its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MembersKept {
    /// By a keeper or in the card files.
    OnThisMachine,
    Nowhere,
}

/// What an agent that was given no name does to have one for `join`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WayToAName {
    ChooseANewOne,
    AskWhoseKeyThisIs,
    ChooseAny,
}

impl WayToAName {
    /// The way that is left by how the session's key comes to it and where members are kept: a handed key has its name already, which its user knows.
    #[must_use]
    pub const fn left_by(key: KeySource, kept: MembersKept) -> Self {
        match (key, kept) {
            (KeySource::Handed, MembersKept::OnThisMachine | MembersKept::Nowhere) => {
                Self::AskWhoseKeyThisIs
            }
            (KeySource::NotHanded, MembersKept::OnThisMachine) => Self::ChooseANewOne,
            (KeySource::NotHanded, MembersKept::Nowhere) => Self::ChooseAny,
        }
    }
}

impl fmt::Display for WayToAName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::ChooseANewOne => "choose one that says what you do, and add `new: true`",
            Self::AskWhoseKeyThisIs => "ask your user which name this key has",
            Self::ChooseAny => "choose one that says what you do",
        })
    }
}

/// A member's key as it is handed to a session, in a text that says what it is; no debug text can show it, since it has none.
#[derive(Clone)]
pub struct HandedKey(SecretKey);

impl HandedKey {
    /// How many bytes the text of a key has.
    pub(crate) const TEXT_BYTES: usize = MEMBER_KEY_PREFIX.len() + HEX_CHARS_PER_KEY;

    /// The key to be handed to a session.
    #[must_use]
    pub const fn of(key: SecretKey) -> Self {
        Self(key)
    }

    /// The one text the key is handed over in.
    #[must_use]
    pub fn text(&self) -> String {
        format!(
            "{MEMBER_KEY_PREFIX}{}",
            render_key_bytes(&self.0.to_bytes())
        )
    }

    /// What the text consists of, in the words of a help or a refusal.
    #[must_use]
    pub fn text_in_words() -> String {
        format!("`{MEMBER_KEY_PREFIX}` and {HEX_CHARS_PER_KEY} hexadecimal digits")
    }

    /// The key that the text hands over, none where it is any other text.
    pub(crate) fn in_text(text: &str) -> Option<Self> {
        let digits = digits_in_line(MEMBER_KEY_PREFIX, text)?;
        parse_secret_key(digits).ok().map(Self)
    }

    /// The key itself.
    pub(crate) fn into_key(self) -> SecretKey {
        self.0
    }

    /// The key in the environment's variable for it, none where that is unset or holds blanks alone.
    ///
    /// # Errors
    /// `HandedKeyInvalid` where the variable holds anything but the text of a key between blanks.
    pub fn in_environment(
        environment: impl Fn(Variable) -> Option<OsString>,
    ) -> Result<Option<Self>, HandedKeyInvalid> {
        handed_text(environment, KEY_VARIABLE)
            .map(|text| Self::in_text(&text).ok_or(HandedKeyInvalid))
            .transpose()
    }

    /// The public key by which others know the member.
    pub(crate) fn public_key(&self) -> PublicKey {
        self.0.public()
    }
}

/// The variable for a member's key holds something else, of which nothing is told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandedKeyInvalid;

impl fmt::Display for HandedKeyInvalid {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "`{KEY_VARIABLE}` holds no key: {text} are wanted, as `{teller} make-key` prints them. A public key, as `{teller} list-cards` prints it, is no key to join with.",
            text = HandedKey::text_in_words(),
            teller = Program::Estafette
        )
    }
}

impl std::error::Error for HandedKeyInvalid {}

/// Whose key a join asks for.
#[derive(Clone, Copy)]
pub(crate) enum KeyAsked<'keys> {
    OfAStandingCard(&'keys CardFiles),
    OfANewCard(&'keys CardFiles),
    Handed(&'keys HandedKey),
    MadeByThisRun(&'keys SecretKey),
    AtAKeeper(&'keys Keeper, KeptMember),
}

impl KeyAsked<'_> {
    /// Whether the member is made only as its key is taken, so that a join under way for its name has to end first.
    pub(crate) const fn is_made_as_it_is_taken(self) -> bool {
        matches!(self, Self::AtAKeeper(_, KeptMember::New))
    }
}

/// A member that a join has found and not yet taken: its name, what it shows of itself, and the key it can take.
pub(crate) struct MemberToJoin<'keys> {
    pub(crate) name: Handle,
    pub(crate) public: PublicMapping,
    pub(crate) key: KeyToTake<'keys>,
}

/// The key of a member that a join has found and not yet taken.
pub(crate) enum KeyToTake<'keys> {
    InCardFiles {
        files: &'keys CardFiles,
        public_key: PublicKey,
    },
    Handed(&'keys HandedKey),
    MadeByThisRun(&'keys SecretKey),
    AtAKeeper {
        keeper: &'keys Keeper,
        member: KeptMember,
    },
}

impl MemberToJoin<'_> {
    /// How the member's key comes to this process.
    pub(crate) const fn key_source(&self) -> KeySource {
        match self.key {
            KeyToTake::InCardFiles { .. }
            | KeyToTake::AtAKeeper { .. }
            | KeyToTake::MadeByThisRun(_) => KeySource::NotHanded,
            KeyToTake::Handed(_) => KeySource::Handed,
        }
    }

    /// Takes the member's key for this process by its lock on this machine, after the lock of its key file where it has one, each within the lock retry window on the clock, or after its keeper holds it, whose end meanwhile goes to the run record; the key that this run made for itself is taken as it is.
    pub(crate) async fn take_key(
        &self,
        locks: &KeyLocks,
        clock: &MonotonicClock,
        report: &RunRecord,
    ) -> Result<TakenKey, RefusedJoin> {
        let key = match &self.key {
            KeyToTake::InCardFiles { files, public_key } => {
                MemberKey::OfACard(files.hold_key(&self.name, public_key, &**clock).await?)
            }
            KeyToTake::Handed(key) => MemberKey::Handed((*key).clone()),
            KeyToTake::MadeByThisRun(key) => return Ok(TakenKey::OfThisRunAlone((*key).clone())),
            KeyToTake::AtAKeeper { keeper, member } => MemberKey::AtAKeeper(
                keeper
                    .hold_key(*member, &self.name, clock, report)
                    .await
                    .map_err(|refusal| member.refused_for(refusal))?,
            ),
        };
        locks
            .take(key, clock)
            .await
            .map_err(|refused| match refused {
                KeyLockRefused::HeldByAnother => NameInUse::Here(self.key_source()).into(),
                KeyLockRefused::NotMade(failure) => KeyNotHad::LockNotMade(failure).into(),
            })
    }
}

/// How the key of a session came to it, which decides what helps where another session lives by it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeySource {
    /// Kept under the name of the member, in the card files here or at the keeper, or made by this run, which another name leads away from.
    NotHanded,
    /// Handed to this process, the same under any name.
    Handed,
}

/// The key of a member that this process has and does not live by yet.
pub(crate) enum MemberKey {
    /// Of a card, whose key file this process holds the lock of, which older versions look at alone.
    OfACard(HeldSidecar),
    /// Handed to this process.
    Handed(HandedKey),
    /// Held for this process by a run of its keeper.
    AtAKeeper(KeyHeldByAKeeper),
}

impl MemberKey {
    /// The secret key itself.
    const fn secret_key(&self) -> &SecretKey {
        match self {
            Self::OfACard(key_file) => key_file.secret_key(),
            Self::Handed(HandedKey(key)) => key,
            Self::AtAKeeper(held) => held.secret_key(),
        }
    }
}

/// The key a session is a member by.
pub(crate) enum TakenKey {
    /// One that another process can have too, whose lock on this machine this process holds for as long as it is the member.
    Locked { key: MemberKey, lock: Arc<HeldLock> },
    /// The one this process made for its own run, which nobody else has and which so needs no lock and leaves no file.
    OfThisRunAlone(SecretKey),
}

/// The lock of a public key, which this process holds until the last of its joins that share it lets go, and the task that keeps its file in use, which ends with it.
pub(crate) struct HeldLock {
    file: Arc<File>,
    public_key: PublicKey,
    _use: JoinSet<()>,
}

impl HeldLock {
    /// The lock of the file, used now and from then on by a task of its own.
    ///
    /// # Errors
    /// The failure to set the times of the file.
    fn kept_in_use(
        file: File,
        public_key: PublicKey,
        monotonic: MonotonicClock,
        clock: Clock,
    ) -> io::Result<Self> {
        use_file(&file, &*clock)?;
        let file = Arc::new(file);
        let mut uses = JoinSet::new();
        uses.spawn(use_each_hour(Arc::downgrade(&file), monotonic, clock));
        Ok(Self {
            file,
            public_key,
            _use: uses,
        })
    }
}

/// Sets both times of the file to the wall clock's reading.
fn use_file(file: &File, clock: &(dyn Fn() -> u64 + Send + Sync)) -> io::Result<()> {
    let now = UNIX_EPOCH
        .checked_add(Duration::from_millis(clock()))
        .ok_or(io::ErrorKind::InvalidInput)?;
    file.set_times(FileTimes::new().set_accessed(now).set_modified(now))
}

/// Uses the file each hour of the world's time, one that passed in a sleep of the machine at its wake, for as long as it is held, a use that fails being made up for by the next.
async fn use_each_hour(file: Weak<File>, monotonic: MonotonicClock, clock: Clock) {
    loop {
        let next_use = monotonic.world_now().later_by(LOCK_FILE_USED_EVERY);
        monotonic.world_reached(next_use).await;
        let Some(file) = file.upgrade() else {
            return;
        };
        drop(use_file(&file, &*clock));
    }
}

impl TakenKey {
    /// The member's secret key, which is also its node's endpoint key.
    pub(crate) const fn secret_key(&self) -> &SecretKey {
        match self {
            Self::Locked { key, .. } => key.secret_key(),
            Self::OfThisRunAlone(key) => key,
        }
    }

    /// Gives the key up, so another process can take it at once, keeping the file of its lock open to see one do it, none where it had no lock.
    ///
    /// # Errors
    /// The failure to unlock a file, both being closed then, and so unlocked all the same; or that another join of this process shares the lock, which then goes with it.
    pub(crate) fn release(self) -> io::Result<Option<ReleasedKeyLock>> {
        let Self::Locked { key, lock } = self else {
            return Ok(None);
        };
        match key {
            MemberKey::OfACard(key_file) => key_file.release()?,
            MemberKey::AtAKeeper(held) => drop(held),
            MemberKey::Handed(_) => {}
        }
        let HeldLock { file, .. } = Arc::into_inner(lock)
            .ok_or_else(|| io::Error::other("another join of this process shares the lock"))?;
        file.unlock()?;
        Ok(Some(ReleasedKeyLock {
            unlocked_file: file,
            is_locked_by_another,
        }))
    }
}

/// The locks by which a key has one session on this machine, however the session came by it: files of the runtime directory that hold nothing, are named by the public key and are never removed. The joins of one process share the lock it holds.
pub struct KeyLocks {
    directories: Directories,
    clock: Clock,
    held_here: Mutex<Weak<HeldLock>>,
}

impl KeyLocks {
    /// The locks in the runtime directory, whose files are used at the times the wall clock tells.
    #[must_use]
    pub const fn in_runtime_directory(directories: Directories, clock: Clock) -> Self {
        Self {
            directories,
            clock,
            held_here: Mutex::new(Weak::new()),
        }
    }

    /// These locks for a session with the keys, once a trial, whose file is removed again, has shown that one can be made, or untried where the session takes none.
    ///
    /// # Errors
    /// `KeyLockNotMade` where the trial's file cannot be opened, takes no lock or cannot be removed.
    pub fn tried_where_needed_for(self, keys: &SessionKeys) -> Result<Self, KeyLockNotMade> {
        if !keys.can_be_had_by_others() {
            return Ok(self);
        }
        let trial = self.directories.key_lock_trial_file();
        let tried = open_lock_file(&trial)?.try_lock();
        let removed = remove_file_if_present(&trial);
        let outcome = match tried {
            Ok(()) | Err(TryLockError::WouldBlock) => removed,
            Err(TryLockError::Error(cause)) => Err(cause),
        };
        outcome
            .map(|()| self)
            .map_err(|cause| KeyLockNotMade::of(&trial, &cause))
    }

    /// Takes the key for this process by its lock on this machine, within the lock retry window on the clock.
    pub(crate) async fn take(
        &self,
        key: MemberKey,
        monotonic: &MonotonicClock,
    ) -> Result<TakenKey, KeyLockRefused> {
        let public_key = key.secret_key().public();
        let path = self.directories.key_lock_file(&public_key);
        let file = open_lock_file(&path).map_err(KeyLockRefused::NotMade)?;
        match lock_within_the_retry_window(&file, &**monotonic).await {
            Ok(()) => {
                let lock = HeldLock::kept_in_use(
                    file,
                    public_key,
                    Arc::clone(monotonic),
                    Arc::clone(&self.clock),
                )
                .map_err(|cause| KeyLockRefused::NotMade(KeyLockNotMade::of(&path, &cause)))?;
                let lock = Arc::new(lock);
                *self.held_here() = Arc::downgrade(&lock);
                Ok(TakenKey::Locked { key, lock })
            }
            Err(TryLockError::WouldBlock) => self
                .held_here()
                .upgrade()
                .filter(|held| held.public_key == public_key)
                .map(|lock| TakenKey::Locked { key, lock })
                .ok_or(KeyLockRefused::HeldByAnother),
            Err(TryLockError::Error(cause)) => {
                Err(KeyLockRefused::NotMade(KeyLockNotMade::of(&path, &cause)))
            }
        }
    }

    /// The lock that a join of this process took last, for as long as one of them holds it.
    fn held_here(&self) -> MutexGuard<'_, Weak<HeldLock>> {
        self.held_here
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// Opens the lock file at the path, made empty and for its owner alone where none stands.
fn open_lock_file(path: &Path) -> Result<File, KeyLockNotMade> {
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(OWNER_ONLY_FILE_MODE)
        .open(path)
        .map_err(|cause| KeyLockNotMade::of(path, &cause))
}

/// Why this process does not get the lock of a key.
pub(crate) enum KeyLockRefused {
    HeldByAnother,
    NotMade(KeyLockNotMade),
}

/// A lock that cannot be made in the runtime directory, with the way to another one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyLockNotMade {
    path: PathBuf,
    cause: String,
}

impl KeyLockNotMade {
    /// The failure to make the lock at the path.
    fn of(path: &Path, cause: &io::Error) -> Self {
        Self {
            path: path.to_path_buf(),
            cause: cause.to_string(),
        }
    }
}

impl fmt::Display for KeyLockNotMade {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "cannot lock {}: {}; give the runtime directory another place through {RUNTIME_DIRECTORY_VARIABLE}",
            self.path.display(),
            self.cause
        )
    }
}

impl std::error::Error for KeyLockNotMade {}

/// The lock of a key that this process gave up, with the look that tells whether another one holds it.
pub(crate) struct ReleasedKeyLock {
    unlocked_file: Arc<File>,
    is_locked_by_another: fn(&File) -> io::Result<bool>,
}

impl ReleasedKeyLock {
    /// Waits until another process has claimed the key, seen at so many looks in a row that no command which tries the lock and lets it go passes for one, pausing between looks on the clock.
    ///
    /// # Errors
    /// The failure of a look, which closes the file, so a lock the look could not let go stands in no other process's way.
    pub(crate) async fn claimed_again(self, clock: &dyn MonotonicTime) -> io::Result<()> {
        let mut looks_that_found_it_locked = 0;
        while looks_that_found_it_locked < LOOKS_THAT_TELL_A_CLAIM {
            paused_for(clock, CLAIM_LOOK_INTERVAL).await;
            looks_that_found_it_locked = if (self.is_locked_by_another)(&self.unlocked_file)? {
                looks_that_found_it_locked.saturating_add(1)
            } else {
                0
            };
        }
        Ok(())
    }
}

/// Whether another holder keeps the lock of the file now, by a shared try let go at once, which two processes that look at the same time do not take for each other's claim.
///
/// # Errors
/// The failure to try the lock or to let it go.
fn is_locked_by_another(file: &File) -> io::Result<bool> {
    match file.try_lock_shared() {
        Ok(()) => file.unlock().map(|()| false),
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(failure)) => Err(failure),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::clock::later_by;
    use crate::crypto::KEY_LEN;
    use crate::dirs::scratch::{scratch_directory, scratch_environment};
    use crate::dirs::{CardsDirectoryOverride, OperatingSystemFilesystem};
    use crate::test_clocks::{CLAIM_LOOK_WAITER, StandingClock, runtime_clock};
    use crate::test_waits::{
        BUILT_CLAIM_LOOK_INTERVAL, BUILT_LOOKS_THAT_TELL_A_CLAIM, OrFailTheTest, answered_within,
        found_within, kept_apart_from_child_spawns, wall_clock_ms,
    };

    const CLAIM_SETTLED_WITHIN: Duration = Duration::from_secs(10);
    const LOCK_NOT_LET_GO: &str = "the lock was not let go";

    impl ReleasedKeyLock {
        /// The lock whose every look takes the shared lock, cannot let it go and fails.
        pub(crate) fn whose_looks_keep_the_lock_and_fail(self) -> Self {
            Self {
                is_locked_by_another: |file| {
                    file.try_lock_shared().unwrap();
                    Err(io::Error::other(LOCK_NOT_LET_GO))
                },
                ..self
            }
        }
    }

    impl KeyLocks {
        /// The key of the seed taken for this process, as a session that was handed it takes it.
        pub(crate) async fn taken_here(&self, seed: u8) -> TakenKey {
            self.take(MemberKey::Handed(handed_key(seed)), runtime_clock())
                .await
                .ok()
                .unwrap()
        }

        /// The key of the card file taken for this process, as a session with that card takes it.
        pub(crate) async fn taken_with(&self, key_file: HeldSidecar) -> TakenKey {
            self.take(MemberKey::OfACard(key_file), runtime_clock())
                .await
                .ok()
                .unwrap()
        }
    }

    /// The key of the seed as a session is handed it.
    pub fn handed_key(seed: u8) -> HandedKey {
        HandedKey::of(SecretKey::from_bytes(&[seed; KEY_LEN]))
    }

    /// The base directories made beneath the root.
    fn directories_under(root: &Path) -> Directories {
        Directories::establish(
            scratch_environment(root),
            &OperatingSystemFilesystem::of_this_process().unwrap(),
            CardsDirectoryOverride::Offered(None),
        )
        .unwrap()
    }

    fn block_on_apart_from_child_spawns<Output>(work: impl Future<Output = Output>) -> Output {
        let _apart_from_child_spawns = kept_apart_from_child_spawns();
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(work)
    }

    /// When the test takes the key, by the wall clock.
    const TAKEN_AT_MS: u64 = 1_800_000_000_000;
    const HOUR: Duration = Duration::from_hours(1);
    /// Longer than the three days without use after which a Mac's cleaners remove a file.
    const FOUR_DAYS: Duration = Duration::from_hours(4 * 24);
    /// How the clock names who waits for the next hour of a held lock.
    const NEXT_USE_WAITER: &str = "the next use of a held lock's file";

    /// Waits until the file was last read and written at the milliseconds of the wall clock.
    async fn used_at(lock_file: &Path, wall_ms: u64) {
        let used = UNIX_EPOCH
            .checked_add(Duration::from_millis(wall_ms))
            .unwrap();
        found_within(
            CLAIM_SETTLED_WITHIN,
            &format!("use of the lock's file at {wall_ms} ms"),
            async || {
                let file = std::fs::metadata(lock_file).unwrap();
                (file.modified().unwrap() == used && file.accessed().unwrap() == used).then_some(())
            },
        )
        .await
        .or_fail_the_test();
    }

    #[test]
    fn a_key_is_handed_in_point_1a_the_file_of_a_held_lock_is_used_as_it_is_taken_each_hour_and_at_a_wake_and_by_no_task_once_it_is_let_go()
     {
        let directory = scratch_directory("session-keys", "file_in_use");
        let directories = directories_under(&directory);
        let lock_file = directories.key_lock_file(&handed_key(24).public_key());
        let wall_ms = Arc::new(AtomicU64::new(TAKEN_AT_MS));
        let locks = KeyLocks::in_runtime_directory(directories, {
            let wall_ms = Arc::clone(&wall_ms);
            Arc::new(move || wall_ms.load(Ordering::SeqCst))
        });
        let passed = |span: Duration| {
            let span = u64::try_from(span.as_millis()).unwrap();
            wall_ms.fetch_add(span, Ordering::SeqCst) + span
        };
        block_on_apart_from_child_spawns(async {
            let clock = StandingClock::standing_now();
            let tasks = || {
                tokio::runtime::Handle::current()
                    .metrics()
                    .num_alive_tasks()
            };
            let tasks_before = tasks();

            let taken = locks
                .take(MemberKey::Handed(handed_key(24)), &clock.monotonic())
                .await
                .ok()
                .unwrap();
            used_at(&lock_file, TAKEN_AT_MS).await;
            for _ in 0..2 {
                clock
                    .asked_to_wake(NEXT_USE_WAITER, later_by(clock.now(), HOUR))
                    .await;
                let an_hour_later = passed(HOUR);
                clock.move_forward(HOUR);
                used_at(&lock_file, an_hour_later).await;
            }
            clock
                .asked_to_wake(NEXT_USE_WAITER, later_by(clock.now(), HOUR))
                .await;
            let at_the_wake = passed(FOUR_DAYS);
            clock.sleep_through(FOUR_DAYS);
            used_at(&lock_file, at_the_wake).await;

            let _released = taken.release().unwrap();
            found_within(
                CLAIM_SETTLED_WITHIN,
                "end of every task of the lock",
                async || (tasks() == tasks_before).then_some(()),
            )
            .await
            .or_fail_the_test();
        });
    }

    #[test]
    fn a_key_is_handed_in_point_1a_a_process_shares_its_own_lock_among_its_joins_until_the_last_lets_go_and_never_one_it_gave_up()
     {
        let directory = scratch_directory("session-keys", "shared_lock");
        let [here, another_process] = [(); 2].map(|()| {
            KeyLocks::in_runtime_directory(directories_under(&directory), Arc::new(wall_clock_ms))
        });
        let take_there = async || {
            another_process
                .take(MemberKey::Handed(handed_key(25)), runtime_clock())
                .await
        };
        block_on_apart_from_child_spawns(async {
            let first = here.taken_here(25).await;
            let second = here.taken_here(25).await;

            assert!(first.release().is_err());
            assert!(matches!(
                take_there().await,
                Err(KeyLockRefused::HeldByAnother)
            ));
            let _given_up = second.release().unwrap();
            let _held_there = take_there().await.ok().unwrap();
            assert!(matches!(
                here.take(MemberKey::Handed(handed_key(25)), runtime_clock())
                    .await,
                Err(KeyLockRefused::HeldByAnother)
            ));
        });
    }

    /// Runs the work with a key taken and given up by this process, which looks on its own task whether another one took it, on a clock the work moves look by look.
    fn beside_a_stopping_process_that_looks<Work: Future<Output = ()>>(
        test_name: &str,
        seed: u8,
        work: impl FnOnce(PathBuf, StandingClock, tokio::task::JoinHandle<()>) -> Work,
    ) {
        let directory = scratch_directory("session-keys", test_name);
        let directories = directories_under(&directory);
        let lock_file = directories.key_lock_file(&handed_key(seed).public_key());
        let locks = KeyLocks::in_runtime_directory(directories, Arc::new(wall_clock_ms));
        block_on_apart_from_child_spawns(async {
            let released = locks.taken_here(seed).await.release().unwrap().unwrap();
            let clock = StandingClock::standing_now();
            let looking = tokio::spawn({
                let clock = clock.clone();
                async move { released.claimed_again(&clock).await.unwrap() }
            });
            work(lock_file, clock, looking).await;
        });
    }

    /// Moves the clock to the next look and waits until that look is over, which the ask for the one after it shows.
    async fn one_look_passed(clock: &StandingClock) {
        clock
            .moved_by_the_span_a_waiter_waits(CLAIM_LOOK_WAITER, BUILT_CLAIM_LOOK_INTERVAL)
            .await;
        clock
            .asked_to_wake(
                CLAIM_LOOK_WAITER,
                later_by(clock.now(), BUILT_CLAIM_LOOK_INTERVAL),
            )
            .await;
    }

    #[test]
    fn a_command_that_tries_the_lock_and_lets_it_go_passes_for_no_claim_and_a_claim_that_lasts_does_spec_3_8()
     {
        beside_a_stopping_process_that_looks(
            "brief_tries",
            21,
            async |lock_file, clock, looking| {
                for _ in 0..BUILT_LOOKS_THAT_TELL_A_CLAIM {
                    let command = File::open(&lock_file).unwrap();
                    command.try_lock().unwrap();
                    one_look_passed(&clock).await;
                    command.unlock().unwrap();
                    one_look_passed(&clock).await;
                }
                assert!(!looking.is_finished());

                let next_process = File::open(&lock_file).unwrap();
                next_process.try_lock().unwrap();
                clock.moved_through_the_looks_that_tell_a_claim().await;
                answered_within(
                    CLAIM_SETTLED_WITHIN,
                    "end of the look that found the key taken",
                    looking,
                )
                .await
                .or_fail_the_test()
                .unwrap();
            },
        );
    }

    #[test]
    fn a_look_that_cannot_let_its_lock_go_ends_the_looking_with_the_failure_and_the_key_free_spec_3_8()
     {
        let directory = scratch_directory("session-keys", "look_keeps_lock");
        let locks =
            KeyLocks::in_runtime_directory(directories_under(&directory), Arc::new(wall_clock_ms));
        block_on_apart_from_child_spawns(async {
            let released = locks.taken_here(23).await.release().unwrap().unwrap();
            let clock = StandingClock::standing_now();
            let looking = released
                .whose_looks_keep_the_lock_and_fail()
                .claimed_again(&clock);
            let looked = answered_within(
                CLAIM_SETTLED_WITHIN,
                "end of the looking that failed",
                async {
                    tokio::join!(
                        looking,
                        clock.moved_by_the_span_a_waiter_waits(
                            CLAIM_LOOK_WAITER,
                            BUILT_CLAIM_LOOK_INTERVAL
                        ),
                    )
                    .0
                },
            )
            .await
            .or_fail_the_test();

            assert_eq!(looked.unwrap_err().to_string(), LOCK_NOT_LET_GO);
            answered_within(
                CLAIM_SETTLED_WITHIN,
                "taking of the key whose look failed",
                locks.taken_here(23),
            )
            .await
            .or_fail_the_test();
        });
    }

    #[test]
    fn two_stopping_processes_of_one_key_that_look_at_once_pass_for_no_claim_to_each_other_spec_3_8()
     {
        beside_a_stopping_process_that_looks(
            "looks_at_once",
            22,
            async |lock_file, clock, looking| {
                let other_that_looks = File::open(&lock_file).unwrap();
                other_that_looks.try_lock_shared().unwrap();
                for _ in 0..BUILT_LOOKS_THAT_TELL_A_CLAIM {
                    one_look_passed(&clock).await;
                }

                assert!(!looking.is_finished());
            },
        );
    }
}
