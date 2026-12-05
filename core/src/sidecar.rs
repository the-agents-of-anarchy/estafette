use std::fmt;
use std::fs::{File, TryLockError, remove_file};
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use crate::card::{HANDLE_FIELD, PUBLIC_KEY_FIELD};
use crate::clock::{MonotonicTime, later_by};
use crate::crypto::KEY_LEN;
use crate::handle::Handle;
use crate::keys::{
    SECRET_KEY_LINE_MAX_BYTES, parse_secret_key, render_public_key, render_secret_key,
};
use estafette_private_entry::{
    OWNER_ONLY_FILE_MODE, PERMISSION_BITS_MASK, create_new_owner_only_file, remove_file_if_present,
    with_cleanup_outcome, write_new_file_atomically,
};
use iroh::{PublicKey, SecretKey};

pub(crate) const CARD_FILE_MODE: u32 = 0o644;
pub const SEED_BYTES: usize = KEY_LEN;
const PUBLIC_KEY_BYTES: usize = KEY_LEN;
const LOCK_RETRY_WINDOW: Duration = Duration::from_millis(200);
const LOCK_RETRY_INTERVAL: Duration = Duration::from_millis(10);
const LINE_TERMINATOR: &str = "\n";
const SIDECAR_READ_LIMIT_BYTES: usize = SECRET_KEY_LINE_MAX_BYTES + 1;

/// Why a sidecar fails the claim checks of spec 3.5, all reported as `sidecar_invalid`.
#[derive(Debug, PartialEq, Eq)]
pub enum InvalidSidecar {
    Missing,
    PermissionsNotOwnerReadWrite { mode: u32 },
    SeedNotThirtyTwoHexBytes,
    PublicKeyDiffersFromCard,
}

/// A refusal or failure of reading, locking, or creating a card with its sidecar.
#[derive(Debug)]
pub enum SidecarError {
    Invalid(InvalidSidecar),
    CardHeld,
    AlreadyExists,
    Io(io::Error),
}

impl fmt::Display for SidecarError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(InvalidSidecar::Missing) => formatter.write_str(
                "the sidecar of the card does not exist; only `create card` mints one",
            ),
            Self::Invalid(InvalidSidecar::PermissionsNotOwnerReadWrite { mode }) => write!(
                formatter,
                "the sidecar has permissions {mode:04o}; only 0600 is accepted"
            ),
            Self::Invalid(InvalidSidecar::SeedNotThirtyTwoHexBytes) => formatter.write_str(
                "the sidecar holds no 64 hexadecimal characters of either case, with an optional final newline",
            ),
            Self::Invalid(InvalidSidecar::PublicKeyDiffersFromCard) => formatter.write_str(
                "the public key derived from the sidecar differs from the public_key of the card",
            ),
            Self::CardHeld => formatter.write_str("another process holds this card"),
            Self::AlreadyExists => formatter
                .write_str("the card or its sidecar already exists; create never overwrites"),
            Self::Io(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for SidecarError {}

impl From<io::Error> for SidecarError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// A validated sidecar whose exclusive lock lives as long as this value.
pub struct HeldSidecar {
    _locked_file: File,
    secret_key: SecretKey,
}

impl HeldSidecar {
    /// The card's secret key, which is also the node's endpoint key.
    #[must_use]
    pub const fn secret_key(&self) -> &SecretKey {
        &self.secret_key
    }
}

/// Validates the sidecar against the card's public key, then locks it within the retry window, pausing between tries on the clock.
///
/// # Errors
/// `Invalid` for a missing, loosely permitted, malformed, or mismatched sidecar; `CardHeld` when another holder keeps the lock past the window.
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
        _locked_file: file,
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

/// Derives the key pair from the given seed, writes the 0600 sidecar durably, then writes a card of handle and public key.
///
/// # Errors
/// `AlreadyExists` when either file exists, and `Io` when a path names no directory; nothing is written then.
pub fn create_card(
    card_path: &Path,
    sidecar_path: &Path,
    handle: &Handle,
    seed: [u8; SEED_BYTES],
) -> Result<PublicKey, SidecarError> {
    create_card_removing_files_with(
        remove_file_if_present,
        |path: &Path| remove_file(path),
        sync_to_disk,
        card_path,
        sidecar_path,
        handle.as_str(),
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
    handle: &str,
    seed: [u8; SEED_BYTES],
) -> Result<PublicKey, SidecarError> {
    require_directory_of(card_path)?;
    let sidecar_directory = require_directory_of(sidecar_path)?;
    refuse_existing_card(card_path)?;
    let secret_key = SecretKey::from_bytes(&seed);
    let public_key = secret_key.public();
    write_sidecar_durably(sidecar_path, sidecar_directory, &secret_key, sync)?;
    write_card(card_path, handle, &public_key, remove_temporary)
        .map_err(|failure| failed_card_write(failure, card_path, sidecar_path, remove_sidecar))?;
    Ok(public_key)
}

/// The card write's failure, naming the sidecar left behind and why its removal failed when the card is absent and the removal failed too.
fn failed_card_write(
    failure: io::Error,
    card_path: &Path,
    sidecar_path: &Path,
    remove_sidecar: impl FnOnce(&Path) -> io::Result<()>,
) -> SidecarError {
    let cleanup = card_path.try_exists().and_then(|card_exists| {
        if card_exists {
            Ok(())
        } else {
            remove_sidecar(sidecar_path)
        }
    });
    match cleanup {
        Ok(()) => creation_failure(failure),
        Err(_) => SidecarError::Io(with_cleanup_outcome(failure, sidecar_path, cleanup)),
    }
}

/// Refuses a card path that already holds an entry.
fn refuse_existing_card(card_path: &Path) -> Result<(), SidecarError> {
    if card_path.try_exists()? {
        Err(SidecarError::AlreadyExists)
    } else {
        Ok(())
    }
}

/// Returns the directory that holds the path, refusing a path that names none.
fn require_directory_of(path: &Path) -> Result<&Path, SidecarError> {
    path.parent()
        .filter(|directory| !directory.as_os_str().is_empty())
        .ok_or_else(|| {
            SidecarError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} names no directory", path.display()),
            ))
        })
}

/// Creates the owner-only sidecar with the secret key and syncs the file and its directory.
fn write_sidecar_durably(
    sidecar_path: &Path,
    sidecar_directory: &Path,
    secret_key: &SecretKey,
    sync: impl Fn(&File) -> io::Result<()>,
) -> Result<(), SidecarError> {
    let mut file = create_new_owner_only_file(sidecar_path).map_err(creation_failure)?;
    file.write_all(render_secret_key(secret_key).as_bytes())?;
    sync(&file)?;
    sync(&File::open(sidecar_directory)?)?;
    Ok(())
}

/// Forces the file or directory to disk.
fn sync_to_disk(file: &File) -> io::Result<()> {
    file.sync_all()
}

/// Writes the card of the handle and public key atomically, never over an existing file.
fn write_card(
    card_path: &Path,
    handle: &str,
    public_key: &PublicKey,
    remove_temporary: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let contents = format!(
        "{HANDLE_FIELD}: {handle}{LINE_TERMINATOR}{PUBLIC_KEY_FIELD}: {}{LINE_TERMINATOR}",
        render_public_key(public_key)
    );
    write_new_file_atomically(card_path, &contents, CARD_FILE_MODE, remove_temporary)
}

/// Reads an already-existing entry as `AlreadyExists` and any other failure as input-output.
fn creation_failure(error: io::Error) -> SidecarError {
    match error.kind() {
        io::ErrorKind::AlreadyExists => SidecarError::AlreadyExists,
        _ => SidecarError::Io(error),
    }
}

/// Opens the sidecar after judging, without opening it, that it is a regular file once followed through any link, so that no open can wait on another process.
fn open_regular_sidecar(sidecar_path: &Path) -> Result<File, SidecarError> {
    let kind = std::fs::metadata(sidecar_path).map_err(sidecar_io_error)?;
    if !kind.is_file() {
        return Err(SidecarError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not a regular file", sidecar_path.display()),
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
    let not_a_seed = || SidecarError::Invalid(InvalidSidecar::SeedNotThirtyTwoHexBytes);
    let text = std::str::from_utf8(&contents).map_err(|_not_utf8| not_a_seed())?;
    parse_secret_key(text).map_err(|_refused| not_a_seed())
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

/// Locks the file, pausing between tries on the clock until the retry window ends.
async fn acquire_exclusive_lock(
    file: &File,
    clock: &dyn MonotonicTime,
) -> Result<(), SidecarError> {
    let mut waited = Duration::ZERO;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(()),
            Err(TryLockError::WouldBlock) if waited < LOCK_RETRY_WINDOW => {
                clock
                    .reached(later_by(clock.now(), LOCK_RETRY_INTERVAL))
                    .await;
                waited = waited.saturating_add(LOCK_RETRY_INTERVAL);
            }
            Err(TryLockError::WouldBlock) => return Err(SidecarError::CardHeld),
            Err(TryLockError::Error(error)) => return Err(SidecarError::Io(error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dirs::scratch::{self, ScratchDirectory, names_in, scratch_directory};
    use crate::net::direct::tests::StandingClock;
    use crate::seeded_draws::Draws;
    use crate::test_waits::{
        BUILT_LOCK_RETRY_INTERVAL, BUILT_PAUSES_IN_THE_LOCK_RETRY_WINDOW, FIFO_WORK_ENDS_WITHIN,
        FifoWithNoWriter, ended_on_a_thread_within, kept_apart_from_child_spawns,
    };
    use data_encoding::HEXLOWER;
    use std::future::Future;
    use std::path::PathBuf;

    const CLAIM_SETTLED_WITHIN: Duration = Duration::from_secs(10);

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

    async fn clock_moved_by_one_pause_once_the_claim_waits_on_it(clock: &StandingClock) {
        let pause_ends_at = later_by(clock.now(), BUILT_LOCK_RETRY_INTERVAL);
        clock
            .asked_to_wake("the claim's pause between lock tries", pause_ends_at)
            .await;
        clock.move_forward(BUILT_LOCK_RETRY_INTERVAL);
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
            clock
                .asked_to_wake("the claim's pause between lock tries", pause_ends_at)
                .await;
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

        for _ in 0..BUILT_PAUSES_IN_THE_LOCK_RETRY_WINDOW {
            clock_moved_by_one_pause_once_the_claim_waits_on_it(&clock).await;
        }

        let outcome = settled(second, "the refusal after the last pause").await;
        assert!(matches!(outcome, Err(SidecarError::CardHeld)));
        assert_eq!(
            outcome.err().unwrap().to_string(),
            "another process holds this card"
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
        assert!(
            refusal.to_string().ends_with("is not a regular file"),
            "{refusal}"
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
            Err(SidecarError::Invalid(
                InvalidSidecar::SeedNotThirtyTwoHexBytes
            ))
        ));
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

    const SIDECAR_UNDER_UMASK_TEST_PATH: &str = "sidecar::tests::a_created_sidecar_is_0600_under_a_umask_that_clears_the_owners_read_bit_spec_3_5";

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
            SIDECAR_UNDER_UMASK_TEST_PATH,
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

        assert!(matches!(outcome, Err(SidecarError::AlreadyExists)));
        assert_eq!(std::fs::read_to_string(&card).unwrap(), "handle: old\n");
        assert!(!sidecar.exists());
    }

    #[test]
    fn create_refuses_an_existing_sidecar_and_leaves_it_and_writes_no_card_spec_3_5() {
        let directory = fresh_directory("create_sidecar_exists");
        let card = directory.join("m.yaml");
        let sidecar = directory.join("m.key");
        let old_contents = format!("{}\n", HEXLOWER.encode(&seed_of(13)));
        write_sidecar(&sidecar, &old_contents, OWNER_ONLY_FILE_MODE);

        let outcome = create_card(&card, &sidecar, &scout_handle(), seed_of(14));

        assert!(matches!(outcome, Err(SidecarError::AlreadyExists)));
        assert_eq!(std::fs::read_to_string(&sidecar).unwrap(), old_contents);
        assert!(!card.exists());
    }

    #[test]
    fn failed_card_write_leaves_no_sidecar_behind_spec_3_5() {
        let directory = fresh_directory("create_card_write_fails");
        let card = directory.join("absent-directory").join("o.yaml");
        let sidecar = directory.join("o.key");

        let outcome = create_card(&card, &sidecar, &scout_handle(), seed_of(16));

        assert!(matches!(outcome, Err(SidecarError::Io(_))));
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
            Err(SidecarError::Io(failure)) if failure.kind() == io::ErrorKind::InvalidInput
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
        let synced: std::cell::RefCell<Vec<Option<u64>>> = std::cell::RefCell::default();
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
            "scout",
            seed_of(19),
        )
        .unwrap();

        let sidecar_bytes = u64::try_from(SECRET_KEY_LINE_MAX_BYTES).unwrap();
        assert_eq!(*synced.borrow(), [Some(sidecar_bytes), None]);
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
    fn a_sidecar_is_read_only_one_byte_past_its_longest_valid_content_spec_3_5() {
        let served = std::cell::Cell::new(0);
        let source = ZeroDigits {
            remaining: OVERSIZED_SIDECAR_BYTES,
            served: &served,
        };

        let outcome = read_secret_key(source);

        assert!(matches!(
            outcome,
            Err(SidecarError::Invalid(
                InvalidSidecar::SeedNotThirtyTwoHexBytes
            ))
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
    const SMALLEST_OVERSIZED_HANDLE_BYTES: u64 = 4096;
    const OVERSIZED_HANDLE_BYTES_SPREAD: u64 = 1_000_000;
    const OVERSIZED_HANDLE_CASES: u64 = 8;
    const CHILD_RAN_FILE: &str = "child-ran";

    fn assert_a_failed_card_write_leaves_nothing_behind(child_ran_path: &Path) {
        std::fs::write(child_ran_path, b"ran").unwrap();
        for case in 0..OVERSIZED_HANDLE_CASES {
            let directory = fresh_directory(&format!("create_card_fails_part_way_{case}"));
            let card = directory.join("r.yaml");
            let sidecar = directory.join("r.key");
            let oversized_bytes = SMALLEST_OVERSIZED_HANDLE_BYTES
                .saturating_add(Draws::seeded(case).below(OVERSIZED_HANDLE_BYTES_SPREAD));
            let handle = "h".repeat(usize::try_from(oversized_bytes).unwrap());

            let outcome = create_card_removing_files_with(
                remove_file_if_present,
                |path: &Path| remove_file(path),
                sync_to_disk,
                &card,
                &sidecar,
                &handle,
                seed_of(u8::try_from(case).unwrap()),
            );

            assert!(
                matches!(outcome, Err(SidecarError::Io(_))),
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
    const ALPHABET_LETTERS: u64 = 26;
    const LONGEST_HANDLE_LETTERS: u64 = 32;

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
            let failure_kind = LEFTOVER_REMOVAL_FAILURE_KINDS[usize::try_from(
                draws.below(u64::try_from(LEFTOVER_REMOVAL_FAILURE_KINDS.len()).unwrap()),
            )
            .unwrap()];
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
                handle.as_str(),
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
            let failure_kind = LEFTOVER_REMOVAL_FAILURE_KINDS[usize::try_from(
                draws.below(u64::try_from(LEFTOVER_REMOVAL_FAILURE_KINDS.len()).unwrap()),
            )
            .unwrap()];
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
                handle.as_str(),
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
                matches!(&failure, SidecarError::Io(error) if error.kind() == missing_directory_failure.kind()),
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
            matches!(&failure, SidecarError::Io(error) if error.kind() == missing_directory_failure.kind()),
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
            "scout",
            seed_of(14),
        );

        let failure = outcome.unwrap_err();
        assert!(
            matches!(failure, SidecarError::AlreadyExists),
            "{failure:?}"
        );
        assert_eq!(
            failure.to_string(),
            "the card or its sidecar already exists; create never overwrites"
        );
        assert_eq!(
            std::fs::read_to_string(&card).unwrap(),
            card_written_by_another_process
        );
        assert!(sidecar.exists());
    }
}
