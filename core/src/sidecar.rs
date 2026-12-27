use std::fmt;
use std::fs::{File, TryLockError, remove_file};
use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::card::{HANDLE_FIELD, PUBLIC_KEY_FIELD, description_lines};
use crate::clock::{MonotonicTime, paused_for};
use crate::crypto::KEY_LEN;
use crate::handle::Handle;
use crate::keys::{HEX_CHARS_PER_KEY, parse_secret_key, render_public_key, render_secret_key};
use estafette_private_entry::{
    OWNER_ONLY_FILE_MODE, PERMISSION_BITS_MASK, remove_file_if_present, same_entry, shell_word,
    with_cleanup_outcome, write_new_file_atomically,
};
use iroh::{PublicKey, SecretKey};

pub(crate) const CARD_FILE_MODE: u32 = 0o644;
pub const SEED_BYTES: usize = KEY_LEN;
const PUBLIC_KEY_BYTES: usize = KEY_LEN;
const LOCK_RETRY_WINDOW: Duration = Duration::from_millis(200);
const LOCK_RETRY_INTERVAL: Duration = Duration::from_millis(10);
/// How often a stopping process looks whether another one claimed its card.
const CLAIM_LOOK_INTERVAL: Duration = Duration::from_millis(100);
/// How many looks in a row find the lock taken before it is a claim, and not a try let go at once.
const LOOKS_THAT_TELL_A_CLAIM: u32 = 2;
const LINE_TERMINATOR: &str = "\n";
/// How much of a sidecar is read, far more than a key takes, so that a key among other bytes is told from none.
pub(crate) const SIDECAR_READ_LIMIT_BYTES: usize = 4096;
/// What mends a sidecar that holds more than its key.
const LEAVE_THE_KEY_ALONE: &str = "leave in it the 64 characters of its key and nothing else, with at most one newline after them";

/// Why a sidecar fails the claim checks of spec 3.5, all reported as `sidecar_invalid`.
#[derive(Debug, PartialEq, Eq)]
pub enum InvalidSidecar {
    Missing,
    PermissionsNotOwnerReadWrite { mode: u32 },
    SeedNotThirtyTwoHexBytes,
    KeyAmongOtherBytes,
    TooLongForAKey,
    PublicKeyDiffersFromCard,
}

/// A refusal or failure of reading or locking a sidecar.
#[derive(Debug)]
pub enum SidecarError {
    Invalid(InvalidSidecar),
    CardHeld,
    Io(io::Error),
}

impl fmt::Display for SidecarError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(InvalidSidecar::Missing) => {
                formatter.write_str("the card's key file is missing")
            }
            Self::Invalid(InvalidSidecar::PermissionsNotOwnerReadWrite { mode }) => write!(
                formatter,
                "the card's key file has permissions {mode:04o}; only {OWNER_ONLY_FILE_MODE:04o} is accepted"
            ),
            Self::Invalid(InvalidSidecar::SeedNotThirtyTwoHexBytes) => formatter
                .write_str("the card's key file holds no key, which is 64 hexadecimal characters"),
            Self::Invalid(InvalidSidecar::KeyAmongOtherBytes) => write!(
                formatter,
                "the card's key file holds 64 or more hexadecimal characters, but not a key's 64 alone: {LEAVE_THE_KEY_ALONE}"
            ),
            Self::Invalid(InvalidSidecar::TooLongForAKey) => write!(
                formatter,
                "the card's key file is {SIDECAR_READ_LIMIT_BYTES} bytes long or longer, too long to be a key: {LEAVE_THE_KEY_ALONE}"
            ),
            Self::Invalid(InvalidSidecar::PublicKeyDiffersFromCard) => {
                formatter.write_str("the card's key file holds the key of another card")
            }
            Self::CardHeld => formatter
                .write_str("another running session or `estafette test-send` holds this card"),
            Self::Io(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for SidecarError {}

impl SidecarError {
    /// What is wrong with the key file at the path, with the act that ends it where one does and the fault does not say it.
    pub(crate) fn with_its_act(&self, key_file: &Path) -> String {
        match self {
            Self::Invalid(InvalidSidecar::PermissionsNotOwnerReadWrite { .. }) => format!(
                "{self}: run `chmod {OWNER_ONLY_FILE_MODE:o} {}`",
                shell_word(key_file)
            ),
            Self::CardHeld => format!("{self}: run this again once it has ended"),
            Self::Invalid(
                InvalidSidecar::Missing
                | InvalidSidecar::SeedNotThirtyTwoHexBytes
                | InvalidSidecar::KeyAmongOtherBytes
                | InvalidSidecar::TooLongForAKey
                | InvalidSidecar::PublicKeyDiffersFromCard,
            )
            | Self::Io(_) => self.to_string(),
        }
    }
}

impl From<io::Error> for SidecarError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// A refusal or failure of creating a card with its sidecar.
#[derive(Debug)]
pub enum CreationError {
    AlreadyExists {
        path: PathBuf,
    },
    StandingKeyUnusable {
        path: PathBuf,
        refusal: SidecarError,
    },
    Io(io::Error),
}

impl fmt::Display for CreationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyExists { path } => write!(
                formatter,
                "{} already exists and was left as it is",
                path.display()
            ),
            Self::StandingKeyUnusable { path, refusal } => write!(
                formatter,
                "cannot use the key file {}, which stands without its card: {}",
                path.display(),
                refusal.with_its_act(path)
            ),
            Self::Io(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for CreationError {}

impl From<io::Error> for CreationError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// A validated sidecar whose exclusive lock lives as long as this value.
pub struct HeldSidecar {
    locked_file: File,
    secret_key: SecretKey,
}

impl HeldSidecar {
    /// The card's secret key, which is also the node's endpoint key.
    #[must_use]
    pub const fn secret_key(&self) -> &SecretKey {
        &self.secret_key
    }

    /// Gives the lock up, so another process can claim the card at once, keeping the sidecar open to see one do it.
    ///
    /// # Errors
    /// The failure to unlock the file, which is closed then, and so unlocked all the same.
    pub(crate) fn release(self) -> io::Result<ReleasedSidecar> {
        self.locked_file.unlock()?;
        Ok(ReleasedSidecar {
            unlocked_file: self.locked_file,
            is_locked_by_another,
        })
    }
}

/// The sidecar of a card this process claimed and gave up, with the look that tells whether another one holds it.
pub(crate) struct ReleasedSidecar {
    unlocked_file: File,
    is_locked_by_another: fn(&File) -> io::Result<bool>,
}

impl ReleasedSidecar {
    /// Waits until another process has claimed the card, seen at so many looks in a row that no command which tries the lock and lets it go passes for one, pausing between looks on the clock.
    ///
    /// # Errors
    /// The failure of a look, which closes the sidecar, so a lock the look could not let go stands in no other process's way.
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

/// Validates the sidecar against the card's public key, then locks it within the retry window, pausing between tries on the clock.
///
/// # Errors
/// `Invalid` for a missing, loosely permitted, malformed, or mismatched sidecar; `CardHeld` when another holder keeps the lock past the window; `Io` when the sidecar is no regular file or cannot be read.
pub async fn claim(
    sidecar_path: &Path,
    card_public_key: &[u8; PUBLIC_KEY_BYTES],
    clock: &dyn MonotonicTime,
) -> Result<HeldSidecar, SidecarError> {
    let mut file = open_regular_sidecar(sidecar_path)?;
    require_owner_read_write_only(&file)?;
    let secret_key = read_secret_key(&mut file)?;
    require_public_key_matches(&secret_key, card_public_key)?;
    acquire_exclusive_lock(&file, clock).await?;
    Ok(HeldSidecar {
        locked_file: file,
        secret_key,
    })
}

/// Reports whether another holder keeps the sidecar lock, by trying it and releasing at once.
///
/// # Errors
/// `Invalid(Missing)` when the sidecar is absent, and `Io` when it is no regular file, which is judged without opening it.
pub fn is_held(sidecar_path: &Path) -> Result<bool, SidecarError> {
    match open_regular_sidecar(sidecar_path)?.try_lock() {
        Ok(()) => Ok(false),
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(error)) => Err(SidecarError::Io(error)),
    }
}

/// What a new card holds beside its public key: its handle, and what it says of its member where that is given.
#[derive(Clone, Copy)]
pub struct CardContents<'a> {
    pub handle: &'a Handle,
    pub description: Option<&'a str>,
}

impl<'a> From<&'a Handle> for CardContents<'a> {
    fn from(handle: &'a Handle) -> Self {
        Self {
            handle,
            description: None,
        }
    }
}

/// Writes a card of the contents for the key that stands at the sidecar path, else for the key of the seed, written there first, 0600 and durable, in place of a file that holds no key.
///
/// # Errors
/// `AlreadyExists` when the card or, met on writing, a key of another creation exists; `StandingKeyUnusable` when the standing key is no regular file, cannot be read, is not 0600, may hold a key among other bytes or is being replaced by another creation; `Io` when a path names no directory or a write fails, which leaves no key it wrote.
pub fn create_card<'a>(
    card_path: &Path,
    sidecar_path: &Path,
    contents: impl Into<CardContents<'a>>,
    seed: [u8; SEED_BYTES],
) -> Result<PublicKey, CreationError> {
    create_card_removing_files_with(
        remove_file_if_present,
        |path: &Path| remove_file(path),
        sync_to_disk,
        card_path,
        sidecar_path,
        contents.into(),
        seed,
    )
}

/// Creates a card as `create_card` does, removing the card's temporary file and, when the card write fails, the sidecar through the given removers.
fn create_card_removing_files_with(
    remove_temporary: impl FnOnce(&Path) -> io::Result<()>,
    remove_sidecar: impl FnOnce(&Path) -> io::Result<()>,
    sync: impl Fn(&File) -> io::Result<()>,
    card_path: &Path,
    sidecar_path: &Path,
    contents: CardContents<'_>,
    seed: [u8; SEED_BYTES],
) -> Result<PublicKey, CreationError> {
    require_directory_of(card_path)?;
    let sidecar_directory = require_directory_of(sidecar_path)?;
    refuse_existing_card(card_path)?;
    let standing_key =
        key_to_keep_at(sidecar_path).map_err(|refusal| CreationError::StandingKeyUnusable {
            path: sidecar_path.to_path_buf(),
            refusal,
        })?;
    let (secret_key, origin) = match standing_key {
        Some(standing_key) => (standing_key, KeyOrigin::StoodAlone),
        None => (mint_key(sidecar_path, &seed)?, KeyOrigin::Minted),
    };
    let public_key = secret_key.public();
    sync_key(sidecar_path, sidecar_directory, sync)
        .and_then(|()| write_card(card_path, contents, &public_key, remove_temporary))
        .map_err(|failure| match origin {
            KeyOrigin::StoodAlone => creation_failure(failure, card_path),
            KeyOrigin::Minted => failed_creation(failure, card_path, sidecar_path, remove_sidecar),
        })?;
    Ok(public_key)
}

/// Where the key of a new card comes from, which decides whether a failed creation takes it away again.
enum KeyOrigin {
    StoodAlone,
    Minted,
}

/// Writes the key of the seed whole at the path, never over an existing file.
fn mint_key(sidecar_path: &Path, seed: &[u8; SEED_BYTES]) -> Result<SecretKey, CreationError> {
    let secret_key = SecretKey::from_bytes(seed);
    write_new_file_atomically(
        sidecar_path,
        &render_secret_key(&secret_key),
        OWNER_ONLY_FILE_MODE,
        remove_file_if_present,
    )
    .map_err(|failure| creation_failure(failure, sidecar_path))?;
    Ok(secret_key)
}

/// The key that stands at the path of a card that does not exist, none once the path holds no key, a file that is no key being removed, and refused when it may hold a key among other bytes or its mode is not 0600.
fn key_to_keep_at(sidecar_path: &Path) -> Result<Option<SecretKey>, SidecarError> {
    let mut file = match open_regular_sidecar(sidecar_path) {
        Err(SidecarError::Invalid(InvalidSidecar::Missing)) => return Ok(None),
        opened => opened?,
    };
    match read_secret_key(&mut file) {
        Ok(secret_key) => {
            require_owner_read_write_only(&file)?;
            Ok(Some(secret_key))
        }
        Err(SidecarError::Invalid(InvalidSidecar::SeedNotThirtyTwoHexBytes)) => {
            remove_broken_key(&file, sidecar_path).map(|()| None)
        }
        Err(refusal) => Err(refusal),
    }
}

/// Removes the broken key file under its lock, unless another creation has put a file of its own at the path since it was judged.
fn remove_broken_key(broken: &File, sidecar_path: &Path) -> Result<(), SidecarError> {
    lock_now(broken)?;
    match std::fs::metadata(sidecar_path) {
        Ok(named) if same_entry(&broken.metadata()?, &named) => {
            Ok(remove_file_if_present(sidecar_path)?)
        }
        Ok(_) => Ok(()),
        Err(failure) if failure.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(failure) => Err(SidecarError::Io(failure)),
    }
}

/// The failure met once the sidecar was written, naming the sidecar left behind and why its removal failed when the card is absent and the removal failed too.
fn failed_creation(
    failure: io::Error,
    card_path: &Path,
    sidecar_path: &Path,
    remove_sidecar: impl FnOnce(&Path) -> io::Result<()>,
) -> CreationError {
    let cleanup = card_path.try_exists().and_then(|card_exists| {
        if card_exists {
            Ok(())
        } else {
            remove_sidecar(sidecar_path)
        }
    });
    match cleanup {
        Ok(()) => creation_failure(failure, card_path),
        Err(_) => CreationError::Io(with_cleanup_outcome(failure, sidecar_path, cleanup)),
    }
}

/// Refuses a card path that already holds an entry.
fn refuse_existing_card(card_path: &Path) -> Result<(), CreationError> {
    if card_path.try_exists()? {
        Err(CreationError::AlreadyExists {
            path: card_path.to_path_buf(),
        })
    } else {
        Ok(())
    }
}

/// Returns the directory that holds the path, refusing a path that names none.
fn require_directory_of(path: &Path) -> Result<&Path, CreationError> {
    path.parent()
        .filter(|directory| !directory.as_os_str().is_empty())
        .ok_or_else(|| {
            CreationError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} names no directory", path.display()),
            ))
        })
}

/// Forces the key file, then its name in its directory, to disk.
fn sync_key(
    sidecar_path: &Path,
    sidecar_directory: &Path,
    sync: impl Fn(&File) -> io::Result<()>,
) -> io::Result<()> {
    sync(&File::open(sidecar_path)?)?;
    sync(&File::open(sidecar_directory)?)
}

/// Forces the file or directory to disk.
fn sync_to_disk(file: &File) -> io::Result<()> {
    file.sync_all()
}

/// Writes the card of the contents and public key atomically, never over an existing file.
fn write_card(
    card_path: &Path,
    contents: CardContents<'_>,
    public_key: &PublicKey,
    remove_temporary: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let text = format!(
        "{HANDLE_FIELD}: {}{LINE_TERMINATOR}{PUBLIC_KEY_FIELD}: {}{LINE_TERMINATOR}{}",
        contents.handle.as_str(),
        render_public_key(public_key),
        contents
            .description
            .map_or_else(String::new, description_lines)
    );
    write_new_file_atomically(card_path, &text, CARD_FILE_MODE, remove_temporary)
}

/// Reads an entry already at the path as `AlreadyExists` and any other failure as input-output.
fn creation_failure(error: io::Error, path: &Path) -> CreationError {
    match error.kind() {
        io::ErrorKind::AlreadyExists => CreationError::AlreadyExists {
            path: path.to_path_buf(),
        },
        _ => CreationError::Io(error),
    }
}

/// Opens the sidecar after judging, without opening it, that it is a regular file once followed through any link, so that no open can wait on another process.
fn open_regular_sidecar(sidecar_path: &Path) -> Result<File, SidecarError> {
    let kind = std::fs::metadata(sidecar_path).map_err(sidecar_io_error)?;
    if !kind.is_file() {
        return Err(SidecarError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the card's key file is not a regular file",
        )));
    }
    File::open(sidecar_path).map_err(sidecar_io_error)
}

/// Reads a missing sidecar as an invalid one and any other failure as input-output.
fn sidecar_io_error(error: io::Error) -> SidecarError {
    match error.kind() {
        io::ErrorKind::NotFound => SidecarError::Invalid(InvalidSidecar::Missing),
        _ => SidecarError::Io(error),
    }
}

/// Refuses a sidecar whose mode is not owner read and write alone.
fn require_owner_read_write_only(file: &File) -> Result<(), SidecarError> {
    let mode = file.metadata()?.permissions().mode() & PERMISSION_BITS_MASK;
    if mode == OWNER_ONLY_FILE_MODE {
        Ok(())
    } else {
        Err(SidecarError::Invalid(
            InvalidSidecar::PermissionsNotOwnerReadWrite { mode },
        ))
    }
}

/// Reads the secret key from at most the sidecar's read limit of its text.
fn read_secret_key(source: impl Read) -> Result<SecretKey, SidecarError> {
    let mut contents = Vec::new();
    source
        .take(u64::try_from(SIDECAR_READ_LIMIT_BYTES).map_err(io::Error::other)?)
        .read_to_end(&mut contents)?;
    std::str::from_utf8(&contents)
        .ok()
        .and_then(|text| parse_secret_key(text).ok())
        .ok_or_else(|| SidecarError::Invalid(why_no_key(&contents)))
}

/// Why contents that are no key are none, those that hold as many hexadecimal digits as a key, wherever they stand, told from the rest.
fn why_no_key(contents: &[u8]) -> InvalidSidecar {
    let hex_digits = contents
        .iter()
        .filter(|byte| byte.is_ascii_hexdigit())
        .count();
    if hex_digits >= HEX_CHARS_PER_KEY {
        InvalidSidecar::KeyAmongOtherBytes
    } else if contents.len() >= SIDECAR_READ_LIMIT_BYTES {
        InvalidSidecar::TooLongForAKey
    } else {
        InvalidSidecar::SeedNotThirtyTwoHexBytes
    }
}

/// Refuses a secret key whose public key is not the card's.
fn require_public_key_matches(
    secret_key: &SecretKey,
    card_public_key: &[u8; PUBLIC_KEY_BYTES],
) -> Result<(), SidecarError> {
    if secret_key.public().as_bytes() == card_public_key {
        Ok(())
    } else {
        Err(SidecarError::Invalid(
            InvalidSidecar::PublicKeyDiffersFromCard,
        ))
    }
}

/// Locks the file by one try, refusing when another holder keeps it.
fn lock_now(file: &File) -> Result<(), SidecarError> {
    file.try_lock().map_err(|refusal| match refusal {
        TryLockError::WouldBlock => SidecarError::CardHeld,
        TryLockError::Error(error) => SidecarError::Io(error),
    })
}

/// Locks the file, pausing between tries on the clock until the retry window ends.
async fn acquire_exclusive_lock(
    file: &File,
    clock: &dyn MonotonicTime,
) -> Result<(), SidecarError> {
    let mut waited = Duration::ZERO;
    loop {
        match lock_now(file) {
            Err(SidecarError::CardHeld) if waited < LOCK_RETRY_WINDOW => {
                paused_for(clock, LOCK_RETRY_INTERVAL).await;
                waited = waited.saturating_add(LOCK_RETRY_INTERVAL);
            }
            settled => return settled,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::later_by;
    use crate::dirs::scratch::{self, ScratchDirectory, names_in, scratch_directory};
    use crate::seeded_draws::Draws;
    use crate::test_clocks::{CLAIM_LOOK_WAITER, CLAIM_PAUSE_WAITER, StandingClock};
    use crate::test_waits::{
        BUILT_CLAIM_LOOK_INTERVAL, BUILT_LOCK_RETRY_INTERVAL, BUILT_LOOKS_THAT_TELL_A_CLAIM,
        FIFO_WORK_ENDS_WITHIN, FifoWithNoWriter, OrFailTheTest, answered_within,
        ended_on_a_thread_within, kept_apart_from_child_spawns,
    };
    use data_encoding::HEXLOWER;
    use std::cell::RefCell;
    use std::ffi::OsString;
    use std::future::Future;
    use std::num::NonZeroU64;

    const CLAIM_SETTLED_WITHIN: Duration = Duration::from_secs(10);
    const LOCK_NOT_LET_GO: &str = "the lock was not let go";

    impl ReleasedSidecar {
        /// The sidecar whose every look takes the shared lock, cannot let it go and fails.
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

    fn unmoved_clock() -> StandingClock {
        StandingClock::standing_now()
    }

    fn fresh_directory(test_name: &str) -> ScratchDirectory {
        scratch_directory("sidecar", test_name)
    }

    fn scout_handle() -> Handle {
        "scout".parse().unwrap()
    }

    fn seed_of(index: u8) -> [u8; SEED_BYTES] {
        let mut seed = [0u8; SEED_BYTES];
        for (position, byte) in seed.iter_mut().enumerate() {
            *byte = index
                .wrapping_mul(31)
                .wrapping_add(u8::try_from(position).unwrap());
        }
        seed
    }

    fn public_key_of(seed: &[u8; SEED_BYTES]) -> [u8; PUBLIC_KEY_BYTES] {
        *SecretKey::from_bytes(seed).public().as_bytes()
    }

    fn write_sidecar(path: &Path, contents: &str, mode: u32) {
        std::fs::write(path, contents).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[tokio::test]
    async fn claim_of_a_valid_sidecar_yields_its_secret_key_spec_3_5() {
        let directory = fresh_directory("claim_valid");
        let seed = seed_of(1);
        let sidecar = directory.join("a.key");
        write_sidecar(
            &sidecar,
            &format!("{}\n", HEXLOWER.encode(&seed)),
            OWNER_ONLY_FILE_MODE,
        );

        let held = claim(&sidecar, &public_key_of(&seed), &unmoved_clock())
            .await
            .unwrap();

        assert_eq!(held.secret_key().to_bytes(), seed);
    }

    fn sidecar_of(directory: &Path, file_name: &str, seed: &[u8; SEED_BYTES]) -> PathBuf {
        let sidecar = directory.join(file_name);
        write_sidecar(
            &sidecar,
            &format!("{}\n", HEXLOWER.encode(seed)),
            OWNER_ONLY_FILE_MODE,
        );
        sidecar
    }

    fn block_on_apart_from_child_spawns<Output>(work: impl Future<Output = Output>) -> Output {
        let _apart_from_child_spawns = kept_apart_from_child_spawns();
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(work)
    }

    fn claim_on_its_own_task(
        sidecar: &Path,
        public_key: [u8; PUBLIC_KEY_BYTES],
        clock: &StandingClock,
    ) -> tokio::task::JoinHandle<Result<HeldSidecar, SidecarError>> {
        let sidecar = sidecar.to_path_buf();
        let clock = clock.clone();
        tokio::spawn(async move { claim(&sidecar, &public_key, &clock).await })
    }

    async fn settled<Output>(task: tokio::task::JoinHandle<Output>, what: &str) -> Output {
        tokio::time::timeout(CLAIM_SETTLED_WITHIN, task)
            .await
            .unwrap_or_else(|_elapsed| panic!("{what} not settled within {CLAIM_SETTLED_WITHIN:?}"))
            .unwrap()
    }

    #[test]
    fn claim_tries_again_only_once_the_handed_clock_has_moved_by_the_pause_and_holds_once_the_holder_lets_go_spec_3_14()
     {
        let directory = fresh_directory("claim_retries");
        let seed = seed_of(2);
        let public_key = public_key_of(&seed);
        let sidecar = sidecar_of(&directory, "b.key", &seed);
        block_on_apart_from_child_spawns(async {
            let clock = StandingClock::standing_now();
            let holder = claim(&sidecar, &public_key, &clock).await.unwrap();
            let pause_ends_at = later_by(clock.now(), BUILT_LOCK_RETRY_INTERVAL);
            let second = claim_on_its_own_task(&sidecar, public_key, &clock);
            clock.asked_to_wake(CLAIM_PAUSE_WAITER, pause_ends_at).await;
            drop(holder);

            assert!(
                !second.is_finished(),
                "the claim tried again before the clock moved"
            );
            clock.move_forward(BUILT_LOCK_RETRY_INTERVAL);
            let held = settled(second, "the claim once the holder let go")
                .await
                .unwrap();
            assert_eq!(held.secret_key().to_bytes(), seed);
        });
    }

    #[tokio::test]
    async fn second_claimer_of_one_card_gets_card_held_after_the_tries_of_the_lock_retry_window_with_the_clock_moved_try_by_try_test_6()
     {
        let directory = fresh_directory("two_claimers");
        let seed = seed_of(3);
        let public_key = public_key_of(&seed);
        let sidecar = sidecar_of(&directory, "c.key", &seed);
        let clock = StandingClock::standing_now();
        let _first_holder = claim(&sidecar, &public_key, &clock).await.unwrap();
        let second = claim_on_its_own_task(&sidecar, public_key, &clock);

        clock.moved_through_the_claim_pauses().await;

        let outcome = settled(second, "the refusal after the last pause").await;
        assert!(matches!(outcome, Err(SidecarError::CardHeld)));
        assert_eq!(
            outcome.err().unwrap().to_string(),
            "another running session or `estafette test-send` holds this card"
        );
    }

    #[test]
    fn claim_refuses_a_sidecar_that_is_a_fifo_without_opening_it_spec_864() {
        let fifo = FifoWithNoWriter::made("claim");
        let fifo_path = fifo.path();

        let outcome = ended_on_a_thread_within(
            "end of the claim of a sidecar that is a FIFO",
            FIFO_WORK_ENDS_WITHIN,
            &fifo,
            async move || {
                claim(&fifo_path, &[0; PUBLIC_KEY_BYTES], &unmoved_clock())
                    .await
                    .map(|_held| ())
            },
        );

        let refusal = outcome.unwrap_err();
        assert!(matches!(refusal, SidecarError::Io(_)), "{refusal:?}");
        assert_eq!(
            refusal.to_string(),
            "the card's key file is not a regular file"
        );
    }

    #[tokio::test]
    async fn claim_follows_a_link_to_a_regular_sidecar_spec_864() {
        let directory = fresh_directory("linked");
        let seed = seed_of(12);
        let target = sidecar_of(&directory, "target.key", &seed);
        let link = directory.join("link.key");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let held = claim(&link, &public_key_of(&seed), &unmoved_clock())
            .await
            .unwrap();

        assert_eq!(held.secret_key().to_bytes(), seed);
    }

    #[tokio::test]
    async fn sidecar_with_any_mode_but_0600_is_invalid_test_16() {
        let directory = fresh_directory("loose_mode");
        let seed = seed_of(4);
        for (index, refused_mode) in [0o644, 0o640, 0o660, 0o666, 0o400, 0o700]
            .into_iter()
            .enumerate()
        {
            let sidecar = directory.join(format!("d{index}.key"));
            write_sidecar(
                &sidecar,
                &format!("{}\n", HEXLOWER.encode(&seed)),
                refused_mode,
            );

            let outcome = claim(&sidecar, &public_key_of(&seed), &unmoved_clock()).await;

            assert!(
                matches!(
                    outcome,
                    Err(SidecarError::Invalid(
                        InvalidSidecar::PermissionsNotOwnerReadWrite { mode }
                    )) if mode == refused_mode
                ),
                "mode {refused_mode:o} was not refused"
            );
        }
    }

    #[tokio::test]
    async fn claim_accepts_uppercase_seed_without_newline_spec_3_1() {
        let directory = fresh_directory("uppercase");
        let seed = seed_of(5);
        let sidecar = directory.join("e.key");
        write_sidecar(
            &sidecar,
            &HEXLOWER.encode(&seed).to_uppercase(),
            OWNER_ONLY_FILE_MODE,
        );

        let held = claim(&sidecar, &public_key_of(&seed), &unmoved_clock())
            .await
            .unwrap();

        assert_eq!(held.secret_key().to_bytes(), seed);
    }

    #[tokio::test]
    async fn claim_refuses_a_sidecar_whose_public_key_is_not_the_cards_spec_3_5() {
        let directory = fresh_directory("mismatch");
        let sidecar = directory.join("f.key");
        write_sidecar(
            &sidecar,
            &format!("{}\n", HEXLOWER.encode(&seed_of(6))),
            OWNER_ONLY_FILE_MODE,
        );

        let outcome = claim(&sidecar, &public_key_of(&seed_of(7)), &unmoved_clock()).await;

        assert!(matches!(
            outcome,
            Err(SidecarError::Invalid(
                InvalidSidecar::PublicKeyDiffersFromCard
            ))
        ));
    }

    #[tokio::test]
    async fn claim_refuses_a_missing_sidecar_and_creates_none_spec_3_5() {
        let directory = fresh_directory("missing");
        let sidecar = directory.join("g.key");

        let outcome = claim(&sidecar, &public_key_of(&seed_of(8)), &unmoved_clock()).await;

        assert!(matches!(
            outcome,
            Err(SidecarError::Invalid(InvalidSidecar::Missing))
        ));
        assert!(!sidecar.exists());
    }

    #[tokio::test]
    async fn claim_refuses_a_seed_of_sixty_three_hex_characters_spec_3_5() {
        let directory = fresh_directory("short_seed");
        let sidecar = directory.join("h.key");
        let sixty_three_hex: String = HEXLOWER.encode(&seed_of(9)).chars().skip(1).collect();
        write_sidecar(&sidecar, &sixty_three_hex, OWNER_ONLY_FILE_MODE);

        let outcome = claim(&sidecar, &public_key_of(&seed_of(9)), &unmoved_clock()).await;

        assert!(matches!(
            outcome,
            Err(SidecarError::Invalid(
                InvalidSidecar::SeedNotThirtyTwoHexBytes
            ))
        ));
    }

    #[tokio::test]
    async fn claim_refuses_bytes_after_the_final_newline_spec_3_5() {
        let directory = fresh_directory("trailing_bytes");
        let seed = seed_of(15);
        let sidecar = directory.join("n.key");
        write_sidecar(
            &sidecar,
            &format!("{}\nX", HEXLOWER.encode(&seed)),
            OWNER_ONLY_FILE_MODE,
        );

        let outcome = claim(&sidecar, &public_key_of(&seed), &unmoved_clock()).await;

        assert!(matches!(
            outcome,
            Err(SidecarError::Invalid(InvalidSidecar::KeyAmongOtherBytes))
        ));
    }

    #[tokio::test]
    async fn claim_tells_of_a_key_among_other_bytes_and_how_to_mend_it_session_handed_decision_19()
    {
        let directory = fresh_directory("claim_key_among_bytes");
        let seed = seed_of(30);
        let digits = HEXLOWER.encode(&seed);
        let (first_line, second_line) = digits.split_at(SEED_BYTES);
        for (index, contents) in [
            format!("{digits}\r\n"),
            format!("seed: {digits}\n"),
            format!("{first_line}\n{second_line}\n"),
        ]
        .into_iter()
        .enumerate()
        {
            let sidecar = directory.join(format!("o{index}.key"));
            write_sidecar(&sidecar, &contents, OWNER_ONLY_FILE_MODE);

            let outcome = claim(&sidecar, &public_key_of(&seed), &unmoved_clock()).await;

            assert_eq!(
                outcome.err().unwrap().to_string(),
                "the card's key file holds 64 or more hexadecimal characters, but not a key's 64 alone: leave in it the 64 characters of its key and nothing else, with at most one newline after them",
                "case {index}"
            );
        }
    }

    #[test]
    fn probe_sees_a_held_card_and_leaves_a_free_card_free_spec_837() {
        let directory = fresh_directory("probe");
        let seed = seed_of(10);
        let public_key = public_key_of(&seed);
        let sidecar = sidecar_of(&directory, "i.key", &seed);
        block_on_apart_from_child_spawns(async {
            let holder = claim(&sidecar, &public_key, &unmoved_clock())
                .await
                .unwrap();

            let held_while_claimed = is_held(&sidecar).unwrap();
            drop(holder);
            let held_after_release = is_held(&sidecar).unwrap();
            let reclaim = claim(&sidecar, &public_key, &unmoved_clock()).await;

            assert!(held_while_claimed);
            assert!(!held_after_release);
            reclaim.unwrap();
        });
    }

    /// Runs the work with a card claimed and given up by this process, which looks on its own task whether another one claimed it, on a clock the work moves look by look.
    fn beside_a_stopping_process_that_looks<Work: Future<Output = ()>>(
        test_name: &str,
        seed_index: u8,
        work: impl FnOnce(PathBuf, StandingClock, tokio::task::JoinHandle<()>) -> Work,
    ) {
        let directory = fresh_directory(test_name);
        let seed = seed_of(seed_index);
        let sidecar = sidecar_of(&directory, "z.key", &seed);
        block_on_apart_from_child_spawns(async {
            let released = claim(&sidecar, &public_key_of(&seed), &unmoved_clock())
                .await
                .unwrap()
                .release()
                .unwrap();
            let clock = StandingClock::standing_now();
            let looking = tokio::spawn({
                let clock = clock.clone();
                async move { released.claimed_again(&clock).await.unwrap() }
            });
            work(sidecar.clone(), clock, looking).await;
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
        beside_a_stopping_process_that_looks("brief_tries", 21, async |sidecar, clock, looking| {
            for _ in 0..BUILT_LOOKS_THAT_TELL_A_CLAIM {
                let command = File::open(&sidecar).unwrap();
                command.try_lock().unwrap();
                one_look_passed(&clock).await;
                command.unlock().unwrap();
                one_look_passed(&clock).await;
            }
            assert!(!looking.is_finished());

            let next_process = File::open(&sidecar).unwrap();
            next_process.try_lock().unwrap();
            clock.moved_through_the_looks_that_tell_a_claim().await;
            settled(looking, "the look that found the card claimed").await;
        });
    }

    #[test]
    fn a_look_that_cannot_let_its_lock_go_ends_the_looking_with_the_failure_and_the_card_free_spec_3_8()
     {
        let directory = fresh_directory("look_keeps_lock");
        let seed = seed_of(23);
        let public_key = public_key_of(&seed);
        let sidecar = sidecar_of(&directory, "z.key", &seed);
        block_on_apart_from_child_spawns(async {
            let released = claim(&sidecar, &public_key, &unmoved_clock())
                .await
                .unwrap()
                .release()
                .unwrap();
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
                "claim of the card whose look failed",
                claim(&sidecar, &public_key, &unmoved_clock()),
            )
            .await
            .or_fail_the_test()
            .unwrap();
        });
    }

    #[test]
    fn two_stopping_processes_of_one_card_that_look_at_once_pass_for_no_claim_to_each_other_spec_3_8()
     {
        beside_a_stopping_process_that_looks(
            "looks_at_once",
            22,
            async |sidecar, clock, looking| {
                let other_that_looks = File::open(&sidecar).unwrap();
                other_that_looks.try_lock_shared().unwrap();
                for _ in 0..BUILT_LOOKS_THAT_TELL_A_CLAIM {
                    one_look_passed(&clock).await;
                }

                assert!(!looking.is_finished());
            },
        );
    }

    #[test]
    fn probe_of_a_missing_sidecar_is_invalid_spec_837() {
        let directory = fresh_directory("probe_missing");

        let outcome = is_held(&directory.join("j.key"));

        assert!(matches!(
            outcome,
            Err(SidecarError::Invalid(InvalidSidecar::Missing))
        ));
    }

    #[tokio::test]
    async fn created_card_holds_handle_and_public_key_only_beside_a_claimable_0600_sidecar_spec_3_5()
     {
        let directory = fresh_directory("create");
        let seed = seed_of(11);
        let card = directory.join("k.yaml");
        let sidecar = directory.join("k.key");

        let returned_key = create_card(&card, &sidecar, &scout_handle(), seed).unwrap();

        let public_key = public_key_of(&seed);
        assert_eq!(returned_key.as_bytes(), &public_key);
        assert_eq!(
            std::fs::read_to_string(&card).unwrap(),
            format!(
                "handle: scout\npublic_key: {}\n",
                HEXLOWER.encode(&public_key)
            )
        );
        assert_eq!(
            std::fs::read_to_string(&sidecar).unwrap(),
            format!("{}\n", HEXLOWER.encode(&seed))
        );
        assert_eq!(
            std::fs::metadata(&sidecar).unwrap().permissions().mode() & PERMISSION_BITS_MASK,
            OWNER_ONLY_FILE_MODE
        );
        let held = claim(&sidecar, &public_key, &unmoved_clock())
            .await
            .unwrap();
        assert_eq!(held.secret_key().to_bytes(), seed);
    }

    #[test]
    fn a_created_sidecar_is_0600_under_a_umask_that_clears_the_owners_read_bit_spec_3_5() {
        if let Some(directory) = scratch::directory_handed_by_parent() {
            create_card(
                &directory.join("w.yaml"),
                &directory.join("w.key"),
                &scout_handle(),
                seed_of(15),
            )
            .unwrap();
            return;
        }
        let directory = fresh_directory("create_under_umask");

        scratch::rerun_under_umask(
            a_created_sidecar_is_0600_under_a_umask_that_clears_the_owners_read_bit_spec_3_5,
            scratch::OWNER_READ_CLEARING_UMASK,
            &directory,
        );

        let mode = std::fs::metadata(directory.join("w.key"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & PERMISSION_BITS_MASK, OWNER_ONLY_FILE_MODE);
    }

    #[test]
    fn create_refuses_an_existing_card_and_writes_no_sidecar_spec_3_5() {
        let directory = fresh_directory("create_card_exists");
        let card = directory.join("l.yaml");
        let sidecar = directory.join("l.key");
        std::fs::write(&card, "handle: old\n").unwrap();

        let outcome = create_card(&card, &sidecar, &scout_handle(), seed_of(12));

        assert!(matches!(outcome, Err(CreationError::AlreadyExists { .. })));
        assert_eq!(std::fs::read_to_string(&card).unwrap(), "handle: old\n");
        assert!(!sidecar.exists());
    }

    #[tokio::test]
    async fn create_leaves_an_existing_sidecar_and_writes_its_card_spec_3_5_as_session_handed_decision_19_changes_it()
     {
        let directory = fresh_directory("create_sidecar_exists");
        let card = directory.join("m.yaml");
        let sidecar = sidecar_of(&directory, "m.key", &seed_of(13));

        let returned_key = create_card(&card, &sidecar, &scout_handle(), seed_of(14)).unwrap();

        let held = claim(&sidecar, returned_key.as_bytes(), &unmoved_clock())
            .await
            .unwrap();
        assert_eq!(held.secret_key().to_bytes(), seed_of(13));
        assert_eq!(names_in(&directory), ["m.key", "m.yaml"]);
    }

    #[test]
    fn create_leaves_a_broken_key_file_that_another_creation_holds_session_handed_decision_19() {
        let directory = fresh_directory("broken_key_held");
        let card = directory.join("x.yaml");
        let sidecar = directory.join("x.key");
        write_sidecar(&sidecar, "", OWNER_ONLY_FILE_MODE);
        let _apart_from_child_spawns = kept_apart_from_child_spawns();
        let held_by_another_creation = File::open(&sidecar).unwrap();
        held_by_another_creation.try_lock().unwrap();

        let outcome = create_card(&card, &sidecar, &scout_handle(), seed_of(20));

        assert_eq!(
            outcome.unwrap_err().to_string(),
            format!(
                "cannot use the key file {}, which stands without its card: another running session or `estafette test-send` holds this card: run this again once it has ended",
                sidecar.display()
            )
        );
        assert_eq!(names_in(&directory), ["x.key"]);
        assert_eq!(std::fs::read(&sidecar).unwrap(), Vec::<u8>::new());
    }

    #[test]
    fn a_whole_key_that_took_the_place_of_a_broken_one_since_it_was_judged_stays_session_handed_decision_19()
     {
        let directory = fresh_directory("broken_key_replaced");
        let sidecar = directory.join("y.key");
        write_sidecar(&sidecar, "", OWNER_ONLY_FILE_MODE);
        let judged_broken = File::open(&sidecar).unwrap();
        let of_another_creation = sidecar_of(&directory, "z.key", &seed_of(21));
        std::fs::rename(&of_another_creation, &sidecar).unwrap();

        remove_broken_key(&judged_broken, &sidecar).unwrap();

        assert_eq!(
            read_secret_key(File::open(&sidecar).unwrap())
                .unwrap()
                .to_bytes(),
            seed_of(21)
        );
    }

    #[test]
    fn failed_card_write_leaves_no_sidecar_behind_spec_3_5() {
        let directory = fresh_directory("create_card_write_fails");
        let card = directory.join("absent-directory").join("o.yaml");
        let sidecar = directory.join("o.key");

        let outcome = create_card(&card, &sidecar, &scout_handle(), seed_of(16));

        assert!(matches!(outcome, Err(CreationError::Io(_))));
        assert!(!sidecar.exists());
    }

    const BARE_FILE_NAME: &str = "estafette-bare-sidecar-name.key";
    const OVERSIZED_SIDECAR_BYTES: u64 = 1_000_000;

    #[test]
    fn create_refuses_a_path_naming_no_directory_before_writing_anything_spec_3_5() {
        let directory = fresh_directory("create_bare_name");
        let card = directory.join("p.yaml");

        let outcome = create_card(
            &card,
            Path::new(BARE_FILE_NAME),
            &scout_handle(),
            seed_of(17),
        );

        assert!(matches!(
            &outcome,
            Err(CreationError::Io(failure)) if failure.kind() == io::ErrorKind::InvalidInput
        ));
        assert!(!card.exists());
        assert!(!Path::new(BARE_FILE_NAME).exists());
    }

    #[test]
    fn created_card_has_mode_0644_and_leaves_only_the_card_and_its_sidecar_spec_3_5() {
        let directory = fresh_directory("create_files");
        let card = directory.join("q.yaml");
        let sidecar = directory.join("q.key");

        create_card(&card, &sidecar, &scout_handle(), seed_of(18)).unwrap();

        assert_eq!(
            std::fs::metadata(&card).unwrap().permissions().mode() & PERMISSION_BITS_MASK,
            CARD_FILE_MODE
        );
        assert_eq!(names_in(&directory), ["q.key", "q.yaml"]);
    }

    #[test]
    fn created_sidecar_is_synced_whole_and_then_its_directory_is_synced_spec_3_14() {
        let directory = fresh_directory("create_syncs");
        let card = directory.join("s.yaml");
        let sidecar = directory.join("s.key");
        let synced: RefCell<Vec<Option<u64>>> = RefCell::default();
        let record_sync = |file: &File| {
            let facts = file.metadata()?;
            synced
                .borrow_mut()
                .push((!facts.is_dir()).then_some(facts.len()));
            Ok(())
        };

        create_card_removing_files_with(
            remove_file_if_present,
            |path: &Path| remove_file(path),
            record_sync,
            &card,
            &sidecar,
            (&scout_handle()).into(),
            seed_of(19),
        )
        .unwrap();

        let whole_key = render_secret_key(&SecretKey::from_bytes(&seed_of(19)));
        let sidecar_bytes = u64::try_from(whole_key.len()).unwrap();
        assert_eq!(*synced.borrow(), [Some(sidecar_bytes), None]);
    }

    #[test]
    fn create_refuses_a_link_to_nothing_at_the_keys_name_naming_it_session_handed_decision_19() {
        let directory = fresh_directory("dangling_key_link");
        let sidecar = directory.join("e.key");
        std::os::unix::fs::symlink(directory.join("nothing-here"), &sidecar).unwrap();

        let outcome = create_card(
            &directory.join("e.yaml"),
            &sidecar,
            &scout_handle(),
            seed_of(29),
        );

        assert_eq!(
            outcome.unwrap_err().to_string(),
            format!("{} already exists and was left as it is", sidecar.display())
        );
        assert_eq!(names_in(&directory), ["e.key"]);
    }

    #[test]
    fn a_key_whose_writing_fails_leaves_no_file_session_handed_decision_19() {
        let directory = fresh_directory("create_sync_fails");
        let sync_that_fails = |_file: &File| Err(io::Error::from(io::ErrorKind::StorageFull));

        let outcome = create_card_removing_files_with(
            remove_file_if_present,
            |path: &Path| remove_file(path),
            sync_that_fails,
            &directory.join("a.yaml"),
            &directory.join("a.key"),
            (&scout_handle()).into(),
            seed_of(22),
        );

        assert!(
            matches!(&outcome, Err(CreationError::Io(failure)) if failure.kind() == io::ErrorKind::StorageFull),
            "{outcome:?}"
        );
        assert_eq!(names_in(&directory), Vec::<OsString>::new());
    }

    #[test]
    fn a_key_that_stood_alone_stays_when_its_card_cannot_be_written_session_handed_decision_19() {
        let directory = fresh_directory("standing_key_card_fails");
        let sidecar = sidecar_of(&directory, "c.key", &seed_of(25));
        let left = std::fs::read(&sidecar).unwrap();

        let outcome = create_card(
            &directory.join("absent-directory").join("c.yaml"),
            &sidecar,
            &scout_handle(),
            seed_of(26),
        );

        assert!(matches!(outcome, Err(CreationError::Io(_))), "{outcome:?}");
        assert!(
            std::fs::read(&sidecar).unwrap() == left,
            "the key was replaced"
        );
    }

    #[test]
    fn a_key_that_stood_alone_is_synced_with_its_directory_before_its_card_is_written_session_handed_decision_19()
     {
        let directory = fresh_directory("standing_key_synced");
        let card = directory.join("d.yaml");
        let sidecar = sidecar_of(&directory, "d.key", &seed_of(27));
        let card_stood_at_each_sync = RefCell::new(Vec::new());
        let record_sync = |_synced: &File| {
            card_stood_at_each_sync.borrow_mut().push(card.exists());
            Ok(())
        };

        create_card_removing_files_with(
            remove_file_if_present,
            |path: &Path| remove_file(path),
            record_sync,
            &card,
            &sidecar,
            (&scout_handle()).into(),
            seed_of(28),
        )
        .unwrap();

        assert_eq!(card_stood_at_each_sync.take(), [false, false]);
    }

    #[test]
    fn two_creations_of_one_card_at_once_leave_one_card_that_matches_its_key_session_handed_decision_19()
     {
        let directory = fresh_directory("create_twice_at_once");
        let card = directory.join("b.yaml");
        let sidecar = directory.join("b.key");
        let completed_by_the_other = RefCell::new(None);
        let other_creation_comes_once_the_key_stands = |synced: &File| {
            completed_by_the_other.borrow_mut().get_or_insert_with(|| {
                create_card(&card, &sidecar, &scout_handle(), seed_of(24)).unwrap()
            });
            sync_to_disk(synced)
        };

        let outcome = create_card_removing_files_with(
            remove_file_if_present,
            |path: &Path| remove_file(path),
            other_creation_comes_once_the_key_stands,
            &card,
            &sidecar,
            (&"first".parse::<Handle>().unwrap()).into(),
            seed_of(23),
        );

        assert!(
            matches!(outcome, Err(CreationError::AlreadyExists { .. })),
            "{outcome:?}"
        );
        assert_eq!(
            completed_by_the_other.take().unwrap().as_bytes(),
            &public_key_of(&seed_of(23))
        );
        assert_eq!(
            std::fs::read_to_string(&card).unwrap(),
            format!(
                "handle: scout\npublic_key: {}\n",
                HEXLOWER.encode(&public_key_of(&seed_of(23)))
            )
        );
        assert_eq!(names_in(&directory), ["b.key", "b.yaml"]);
        assert_eq!(
            read_secret_key(File::open(&sidecar).unwrap())
                .unwrap()
                .to_bytes(),
            seed_of(23)
        );
    }

    struct ZeroDigits<'served> {
        remaining: u64,
        served: &'served std::cell::Cell<u64>,
    }

    impl Read for ZeroDigits<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let length = buffer
                .len()
                .min(usize::try_from(self.remaining).map_err(io::Error::other)?);
            let served_now = u64::try_from(length).map_err(io::Error::other)?;
            buffer[..length].fill(b'0');
            self.remaining = self.remaining.saturating_sub(served_now);
            self.served
                .set(self.served.get().saturating_add(served_now));
            Ok(length)
        }
    }

    #[test]
    fn a_sidecar_is_read_no_further_than_its_read_limit_spec_3_5() {
        let served = std::cell::Cell::new(0);
        let source = ZeroDigits {
            remaining: OVERSIZED_SIDECAR_BYTES,
            served: &served,
        };

        let outcome = read_secret_key(source);

        assert!(matches!(
            outcome,
            Err(SidecarError::Invalid(InvalidSidecar::KeyAmongOtherBytes))
        ));
        assert_eq!(
            served.get(),
            u64::try_from(SIDECAR_READ_LIMIT_BYTES).unwrap()
        );
    }

    const POSIX_SHELL: &str = "/bin/sh";
    const SIZE_LIMITED_CHILD_MARKER: &str = "ESTAFETTE_SIDECAR_TEST_FILE_SIZE_LIMITED";
    const CARD_WRITE_FAILURE_TEST_PATH: &str = "sidecar::tests::a_card_write_that_fails_part_way_leaves_nothing_at_its_final_name_for_any_oversized_text_spec_3_5";
    const SIZE_LIMITED_CHILD_SCRIPT: &str = "ulimit -f 1; trap '' XFSZ; exec \"$0\" --exact \"$1\"";
    const SMALLEST_OVERSIZED_DESCRIPTION_BYTES: u64 = 4096;
    const OVERSIZED_DESCRIPTION_BYTES_SPREAD: NonZeroU64 = NonZeroU64::new(1_000_000).unwrap();
    const OVERSIZED_DESCRIPTION_CASES: u64 = 8;
    const CHILD_RAN_FILE: &str = "child-ran";

    fn assert_a_failed_card_write_leaves_nothing_behind(child_ran_path: &Path) {
        std::fs::write(child_ran_path, b"ran").unwrap();
        for case in 0..OVERSIZED_DESCRIPTION_CASES {
            let directory = fresh_directory(&format!("create_card_fails_part_way_{case}"));
            let card = directory.join("r.yaml");
            let sidecar = directory.join("r.key");
            let oversized_bytes = SMALLEST_OVERSIZED_DESCRIPTION_BYTES
                .saturating_add(Draws::seeded(case).below(OVERSIZED_DESCRIPTION_BYTES_SPREAD));
            let description = "d".repeat(usize::try_from(oversized_bytes).unwrap());

            let outcome = create_card_removing_files_with(
                remove_file_if_present,
                |path: &Path| remove_file(path),
                sync_to_disk,
                &card,
                &sidecar,
                CardContents {
                    handle: &scout_handle(),
                    description: Some(&description),
                },
                seed_of(u8::try_from(case).unwrap()),
            );

            assert!(
                matches!(outcome, Err(CreationError::Io(_))),
                "case {case}, {oversized_bytes} bytes"
            );
            assert_eq!(
                directory.read_dir().unwrap().count(),
                0,
                "case {case}, {oversized_bytes} bytes"
            );
        }
    }

    #[test]
    fn a_card_write_that_fails_part_way_leaves_nothing_at_its_final_name_for_any_oversized_text_spec_3_5()
     {
        if let Some(child_ran_path) = std::env::var_os(SIZE_LIMITED_CHILD_MARKER) {
            assert_a_failed_card_write_leaves_nothing_behind(Path::new(&child_ran_path));
            return;
        }
        let marker_directory = fresh_directory("create_card_fails_part_way_marker");
        let child_ran_path = marker_directory.join(CHILD_RAN_FILE);
        let _apart_from_lock_releases = kept_apart_from_child_spawns();

        let child = std::process::Command::new(POSIX_SHELL)
            .args(["-c", SIZE_LIMITED_CHILD_SCRIPT])
            .arg(std::env::current_exe().unwrap())
            .arg(CARD_WRITE_FAILURE_TEST_PATH)
            .env(SIZE_LIMITED_CHILD_MARKER, &child_ran_path)
            .output()
            .unwrap();

        let child_output = String::from_utf8_lossy(&child.stderr);
        assert!(
            child_ran_path.exists(),
            "the child never ran the test: {child_output}"
        );
        assert!(child.status.success(), "{child_output}");
    }

    const LEFTOVER_REMOVAL_CASES: u64 = 40;
    const LEFTOVER_REMOVAL_FAILURE_KINDS: [io::ErrorKind; 5] = [
        io::ErrorKind::PermissionDenied,
        io::ErrorKind::NotFound,
        io::ErrorKind::ReadOnlyFilesystem,
        io::ErrorKind::TimedOut,
        io::ErrorKind::Other,
    ];
    const ALPHABET_LETTERS: NonZeroU64 = NonZeroU64::new(26).unwrap();
    const LONGEST_HANDLE_LETTERS: NonZeroU64 = NonZeroU64::new(32).unwrap();

    fn handle_drawn_by(draws: &mut Draws) -> Handle {
        let letters = draws.below(LONGEST_HANDLE_LETTERS).saturating_add(1);
        (0..letters)
            .map(|_| {
                char::from(
                    b'a'.saturating_add(u8::try_from(draws.below(ALPHABET_LETTERS)).unwrap()),
                )
            })
            .collect::<String>()
            .parse()
            .unwrap()
    }

    #[test]
    fn a_card_whose_temporary_file_cannot_be_removed_stays_with_its_sidecar_and_names_the_leftover_for_any_handle_and_failure_spec_3_5()
     {
        for case in 0..LEFTOVER_REMOVAL_CASES {
            let mut draws = Draws::seeded(case);
            let handle = handle_drawn_by(&mut draws);
            let failure_kind = draws.pick(&LEFTOVER_REMOVAL_FAILURE_KINDS);
            let removal_reason = format!("removal refused in case {case}");
            let directory = fresh_directory(&format!("create_card_leftover_{case}"));
            let card = directory.join("s.yaml");
            let sidecar = directory.join("s.key");
            let seed = seed_of(u8::try_from(case).unwrap());
            let failing_removal =
                |_leftover: &Path| Err(io::Error::new(failure_kind, removal_reason.clone()));

            let outcome = create_card_removing_files_with(
                failing_removal,
                |path: &Path| remove_file(path),
                sync_to_disk,
                &card,
                &sidecar,
                (&handle).into(),
                seed,
            );

            let failure = outcome.unwrap_err().to_string();
            let leftover = directory
                .read_dir()
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|path| *path != card && *path != sidecar)
                .unwrap();
            assert_eq!(
                failure,
                format!(
                    "{} was written; {} was left behind: {removal_reason}",
                    card.display(),
                    leftover.display()
                ),
                "case {case}"
            );
            assert_eq!(
                std::fs::read_to_string(&card).unwrap(),
                format!(
                    "handle: {}\npublic_key: {}\n",
                    handle.as_str(),
                    HEXLOWER.encode(&public_key_of(&seed))
                ),
                "case {case}"
            );
            assert!(sidecar.exists(), "case {case}");
        }
    }

    #[test]
    fn a_card_write_failure_and_a_failed_sidecar_removal_are_both_named_for_any_handle_and_failure_spec_3_5()
     {
        for case in 0..LEFTOVER_REMOVAL_CASES {
            let mut draws = Draws::seeded(case);
            let handle = handle_drawn_by(&mut draws);
            let failure_kind = draws.pick(&LEFTOVER_REMOVAL_FAILURE_KINDS);
            let removal_reason = format!("sidecar removal refused in case {case}");
            let directory = fresh_directory(&format!("create_card_orphaned_sidecar_{case}"));
            let card = directory.join("no-such-directory").join("t.yaml");
            let sidecar = directory.join("t.key");
            let failing_sidecar_removal =
                |_sidecar: &Path| Err(io::Error::new(failure_kind, removal_reason.clone()));

            let outcome = create_card_removing_files_with(
                remove_file_if_present,
                failing_sidecar_removal,
                sync_to_disk,
                &card,
                &sidecar,
                (&handle).into(),
                seed_of(u8::try_from(case).unwrap()),
            );

            let failure = outcome.unwrap_err();
            let missing_directory_failure = File::create(&card).unwrap_err();
            assert_eq!(
                failure.to_string(),
                format!(
                    "{missing_directory_failure}; {} was left behind: {removal_reason}",
                    sidecar.display()
                ),
                "case {case}"
            );
            assert!(
                matches!(&failure, CreationError::Io(error) if error.kind() == missing_directory_failure.kind()),
                "case {case}: {failure:?}"
            );
            assert!(sidecar.exists(), "case {case}");
        }
    }

    #[test]
    fn a_card_that_cannot_be_written_leaves_no_sidecar_and_reports_the_write_failure_alone_spec_3_5()
     {
        let directory = fresh_directory("create_card_removes_sidecar");
        let card = directory.join("no-such-directory").join("u.yaml");
        let sidecar = directory.join("u.key");

        let outcome = create_card(&card, &sidecar, &scout_handle(), seed_of(13));

        let missing_directory_failure = File::create(&card).unwrap_err();
        let failure = outcome.unwrap_err();
        assert_eq!(failure.to_string(), missing_directory_failure.to_string());
        assert!(
            matches!(&failure, CreationError::Io(error) if error.kind() == missing_directory_failure.kind()),
            "{failure:?}"
        );
        assert!(!sidecar.exists());
    }

    #[test]
    fn a_card_that_appears_while_it_is_created_stays_untouched_beside_the_sidecar_spec_3_5() {
        let directory = fresh_directory("create_card_card_appears");
        let card = directory.join("v.yaml");
        let sidecar = directory.join("v.key");
        let card_written_by_another_process = "handle: other\n";
        let writes_the_card_once_the_sidecar_is_durable = |synced: &File| {
            if !card.exists() {
                std::fs::write(&card, card_written_by_another_process)?;
            }
            sync_to_disk(synced)
        };

        let outcome = create_card_removing_files_with(
            remove_file_if_present,
            |path: &Path| remove_file(path),
            writes_the_card_once_the_sidecar_is_durable,
            &card,
            &sidecar,
            (&scout_handle()).into(),
            seed_of(14),
        );

        let failure = outcome.unwrap_err();
        assert!(
            matches!(failure, CreationError::AlreadyExists { .. }),
            "{failure:?}"
        );
        assert_eq!(
            failure.to_string(),
            format!("{} already exists and was left as it is", card.display())
        );
        assert_eq!(
            std::fs::read_to_string(&card).unwrap(),
            card_written_by_another_process
        );
        assert!(sidecar.exists());
    }
}
