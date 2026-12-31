//! The keeper's checks of what it keeps: the network's file, each card with its key, the owner key, the hosts taken out, the members met and the other networks here.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use estafette::cli::checks::{DoctorError, ITEM_SEPARATOR, NamedCheck, Report, Verdict};
use estafette::clock::MonotonicTime;
use estafette::dirs::{DirectoryFilesystem, OperatingSystemFilesystem};
use estafette::event::ExitStatus;
use estafette::handle::Handle;
use estafette_private_entry::{OWNER_ONLY_FILE_MODE, PERMISSION_BITS_MASK, shell_word};
use iroh::PublicKey;

use crate::card_trial::{TrialFilesystem, trial_of_a_card};
use crate::cards::{
    CardFailure, CardRegistryReader, NeededDirectory, ReadCard, card_files_of, card_making_command,
    card_name_of, key_file_refusal, key_files_without_a_card_of, read_card_file,
};
use crate::in_the_way::tells_of_a_closed_directory;
use crate::kept_directories::KeptDirectories;
use crate::kept_here::{NetworkFound, NetworkNamed, WorkedOn};
use crate::network_commands::{
    Failure, NetworkFilesystem, OwnerKeyOrigin, configured_networks, names_of, names_owner,
    owner_key,
};
use crate::network_file::{NetworkFileError, network_read, why_unread};
use crate::refusal::Refusal;
use crate::removed_hosts::RemovedHosts;
use crate::sidecar::{CreationError, SEED_BYTES, SidecarError, claim, require_a_card_can_complete};

/// The permission bits by which others than its owner read a file.
const READ_BITS_OF_GROUP_AND_OTHER: u32 = 0o044;
/// What a check says that asks for the cards where their directory cannot be read, as the check of the cards tells.
const REGISTRY_UNREAD: &str = "the card registry cannot be read";
/// A check of what the keeper keeps.
#[derive(Debug, Clone, Copy)]
enum Check {
    ConfigurationFile,
    Cards,
    Sidecars,
    CardsLock,
    LoneKeys,
    OwnerKey,
    RemovedHosts,
    MembersMet,
    OtherNetworks,
}

impl NamedCheck for Check {
    fn name(self) -> &'static str {
        match self {
            Self::ConfigurationFile => "config",
            Self::Cards => "cards",
            Self::Sidecars => "sidecars",
            Self::CardsLock => "cards-lock",
            Self::LoneKeys => "lone-keys",
            Self::OwnerKey => "owner-key",
            Self::RemovedHosts => "removed-hosts",
            Self::MembersMet => "met-members",
            Self::OtherNetworks => "others",
        }
    }
}

/// The reads the doctor performs beyond the card registry, supplied by the composition root.
pub trait DoctorFilesystem: CardRegistryReader + TrialFilesystem {
    /// Returns the permission bits of the file, such as 0o600.
    ///
    /// # Errors
    ///
    /// Fails when the file cannot be inspected; `NotFound` when it does not exist.
    fn permission_bits(&self, path: &Path) -> io::Result<u32>;
}

impl DoctorFilesystem for OperatingSystemFilesystem {
    /// Reads the permission bits from the file's metadata.
    fn permission_bits(&self, path: &Path) -> io::Result<u32> {
        Ok(fs::metadata(path)?.permissions().mode() & PERMISSION_BITS_MASK)
    }
}

/// What one look at a network's cards found, and what the keeper says of them.
struct CardsSeen {
    network: Handle,
    registry: Result<Vec<RegistryCard>, UnreadPlace>,
    verdict: Verdict,
}

impl CardsSeen {
    /// Looks at the network's cards, and where none can be used tries whether one can be made.
    fn of(
        network: &Handle,
        directories: &KeptDirectories,
        filesystem: &impl DoctorFilesystem,
        fill_seed: &(dyn Fn(&mut [u8; SEED_BYTES]) + Send + Sync),
    ) -> Self {
        let registry = read_registry(filesystem, directories, network);
        let verdict = cards_verdict(&registry, || {
            trial_of_a_card(directories, filesystem, network, fill_seed)
                .unwrap_or_else(|| require_data_directory_of_cards(directories, filesystem))
        });
        Self {
            network: network.clone(),
            registry,
            verdict,
        }
    }
}

/// What one look at the cards directory of the network found: its cards, and what is said of the keys without one and of a lock that was not given.
pub struct KeptCardsSeen<'found> {
    found: &'found NetworkFound,
    cards: CardsSeen,
    lone_keys: Verdict,
    lock_not_given: Option<Verdict>,
}

impl<'found> KeptCardsSeen<'found> {
    /// Looks at what the keeper keeps in the cards directory of the network found, where nobody may make a member meanwhile, whose key stands alone for a moment, or where the file system gave no lock against that for the reason given.
    pub fn of(
        found: &'found NetworkFound,
        lock_not_given: Option<String>,
        directories: &KeptDirectories,
        filesystem: &impl DoctorFilesystem,
        fill_seed: &(dyn Fn(&mut [u8; SEED_BYTES]) + Send + Sync),
    ) -> Self {
        let network = &found.network();
        Self {
            found,
            cards: CardsSeen::of(network, directories, filesystem, fill_seed),
            lone_keys: lone_keys_verdict(directories, filesystem, network),
            lock_not_given: lock_not_given.map(|reason| {
                Verdict::Failed(format!(
                    "{reason}, so no member can be made there: {}",
                    KeptDirectories::have_cards_elsewhere()
                ))
            }),
        }
    }
}

/// Runs the keeper's checks, a line each: those of the network's file, or of whether the first one can be made where none is here, then those of what else is kept, whether or not the network's file stands.
///
/// # Errors
///
/// Returns [`DoctorError`] when the result stream refuses; a failed check is a line and an exit status, not an error.
pub async fn run_on_what_the_keeper_keeps(
    named: &NetworkNamed,
    KeptCardsSeen {
        found,
        cards,
        lone_keys,
        lock_not_given,
    }: KeptCardsSeen<'_>,
    require_first_network_can_be_made: impl FnOnce() -> Result<(), Refusal>,
    directories: &KeptDirectories,
    filesystem: &(impl DoctorFilesystem + NetworkFilesystem + Sync),
    clock: &dyn MonotonicTime,
    stdout: &mut impl Write,
) -> Result<ExitStatus, DoctorError> {
    let mut report = Report::new(stdout);
    let network = &cards.network;
    report.record(
        Check::ConfigurationFile,
        &kept_network_verdict(
            directories,
            filesystem,
            found,
            require_first_network_can_be_made,
        ),
    )?;
    record_the_checks_of_the_cards(&mut report, &cards, directories, clock).await?;
    if let Some(verdict) = lock_not_given {
        report.record(Check::CardsLock, &verdict)?;
    }
    for (check, verdict) in [
        (Check::LoneKeys, lone_keys),
        (
            Check::OwnerKey,
            owner_key_verdict(directories, filesystem, network),
        ),
        (
            Check::RemovedHosts,
            removed_hosts_verdict(directories, filesystem, network),
        ),
        (
            Check::MembersMet,
            members_met_verdict(directories, filesystem, network),
        ),
        (
            Check::OtherNetworks,
            other_networks_verdict(named, directories, filesystem, network),
        ),
    ] {
        report.record(check, &verdict)?;
    }
    Ok(report.exit_status())
}

/// Records the checks of the network's cards and of the keys beside them.
async fn record_the_checks_of_the_cards(
    report: &mut Report<'_, impl Write>,
    CardsSeen {
        network,
        registry,
        verdict,
    }: &CardsSeen,
    directories: &KeptDirectories,
    clock: &dyn MonotonicTime,
) -> Result<(), DoctorError> {
    report.record(Check::Cards, verdict)?;
    let sidecars = sidecars_verdict(directories, network, clock, registry).await;
    report.record(Check::Sidecars, &sidecars)
}

/// What the keeper says of the network it found, which fails where the variable names it and it is not here, since every other verb is refused then.
fn kept_network_verdict(
    directories: &KeptDirectories,
    filesystem: &impl DoctorFilesystem,
    found: &NetworkFound,
    require_first_network_can_be_made: impl FnOnce() -> Result<(), Refusal>,
) -> Verdict {
    match found {
        NetworkFound::ToWorkOn(WorkedOn::Standing(network)) => {
            standing_network_verdict(directories, filesystem, network)
        }
        NetworkFound::ToWorkOn(WorkedOn::InvitedOnly(invited)) => match invited.closed {
            None => Verdict::Passed(invited.to_string()),
            Some(_) => Verdict::Failed(invited.to_string()),
        },
        NetworkFound::ToWorkOn(WorkedOn::NoneYet) => match require_first_network_can_be_made() {
            Ok(()) => no_network_yet(&found.network()),
            Err(refusal) => Verdict::Failed(format!(
                "no network is here yet, and none can be made: {}",
                refusal.with_its_act(filesystem)
            )),
        },
        NetworkFound::NamedAndMissing { network, refusal } => Verdict::Failed(format!(
            "{}{ITEM_SEPARATOR}until {} every other verb is refused, `create` too where a line below names it",
            told_of_an_unread_file(directories, filesystem, refusal),
            if is_of_a_missing_file(refusal)
                || matches!(refusal, NetworkFileError::LinkedToNothing(_))
            {
                "it is here".to_owned()
            } else {
                format!("the file of {} can be looked for", network.as_str())
            }
        )),
    }
}

/// What is said of the file of a network that stands here, which fails too where it holds no network.
fn standing_network_verdict(
    directories: &KeptDirectories,
    filesystem: &impl DoctorFilesystem,
    network: &Handle,
) -> Verdict {
    let verdict = configuration_file_verdict(directories, filesystem, network);
    let file = directories.network_config_file(network);
    let Err(refusal) = network_read(&file, filesystem) else {
        return verdict;
    };
    match (verdict, &refusal) {
        (
            Verdict::Failed(fault),
            NetworkFileError::Read { .. } | NetworkFileError::LinkedToNothing(_),
        ) => Verdict::Failed(fault),
        (Verdict::Failed(fault), _) => Verdict::Failed(format!("{fault}{ITEM_SEPARATOR}{refusal}")),
        (Verdict::Passed(_), _) => Verdict::Failed(refusal.to_string()),
    }
}

/// Passes a machine that no session has joined from yet, naming the network the first one makes.
fn no_network_yet(first: &Handle) -> Verdict {
    Verdict::Passed(format!(
        "no network is here yet: the first session that joins makes `{}`",
        first.as_str()
    ))
}

/// Passes only a configuration file whose permissions are the owner-only mode, naming the networks here beside one that is missing.
fn configuration_file_verdict(
    directories: &KeptDirectories,
    filesystem: &impl DoctorFilesystem,
    network: &Handle,
) -> Verdict {
    let path = &directories.network_config_file(network);
    match filesystem.permission_bits(path) {
        Ok(bits) => owner_only_file_verdict(path, bits),
        Err(source) => Verdict::Failed(told_of_an_unread_file(
            directories,
            filesystem,
            &why_unread(path, source, filesystem),
        )),
    }
}

/// What is said of a network's file that was not read, with the networks here where it is missing.
fn told_of_an_unread_file(
    directories: &KeptDirectories,
    filesystem: &impl CardRegistryReader,
    refusal: &NetworkFileError,
) -> String {
    let networks_beside = if is_of_a_missing_file(refusal) {
        networks_here(directories, filesystem)
    } else {
        String::new()
    };
    format!("{refusal}{networks_beside}")
}

/// Whether the refusal is that of a file which is not here.
fn is_of_a_missing_file(refusal: &NetworkFileError) -> bool {
    matches!(
        refusal,
        NetworkFileError::Read { source, .. } if source.kind() == io::ErrorKind::NotFound
    )
}

/// Passes a file with the owner-only mode alone, naming the command that gives it that mode.
fn owner_only_file_verdict(path: &Path, bits: u32) -> Verdict {
    if bits == OWNER_ONLY_FILE_MODE {
        return Verdict::Passed(format!(
            "{} has permissions {OWNER_ONLY_FILE_MODE:04o}",
            path.display()
        ));
    }
    Verdict::Failed(format!(
        "{} has permissions {bits:04o}{}: run `chmod {OWNER_ONLY_FILE_MODE:o} {}`",
        path.display(),
        if bits & READ_BITS_OF_GROUP_AND_OTHER == 0 {
            format!(", not {OWNER_ONLY_FILE_MODE:04o}")
        } else {
            ", so others can read it".to_owned()
        },
        shell_word(path)
    ))
}

/// Passes a file with the owner-only mode, or one that is not here, in the words given for it.
fn kept_file_verdict(filesystem: &impl DoctorFilesystem, path: &Path, not_kept: String) -> Verdict {
    match filesystem.permission_bits(path) {
        Ok(bits) => owner_only_file_verdict(path, bits),
        Err(absent) if absent.kind() == io::ErrorKind::NotFound => Verdict::Passed(not_kept),
        Err(source) => Verdict::Failed(format!("{}: {source}", path.display())),
    }
}

/// Passes an owner key that is the network's and readable by its owner alone, or one that is not here.
fn owner_key_verdict(
    directories: &KeptDirectories,
    filesystem: &(impl DoctorFilesystem + NetworkFilesystem),
    network: &Handle,
) -> Verdict {
    let path = directories.owner_key_file(network);
    let not_kept = format!(
        "no owner key of `{}` is kept here: the machine that made the network keeps it",
        network.as_str()
    );
    match owner_key(network, directories, filesystem) {
        Err(Failure::NoOwnerKey { .. }) => Verdict::Passed(not_kept),
        Err(refused) => Verdict::Failed(refused.to_string()),
        Ok(owner)
            if names_owner(
                &directories.network_config_file(network),
                &owner,
                filesystem,
            ) == Some(false) =>
        {
            let of_another = Failure::OwnerKeyOfAnotherNetwork {
                network: network.clone(),
                origin: OwnerKeyOrigin::File(path),
            };
            Verdict::Failed(of_another.to_string())
        }
        Ok(_the_networks) => kept_file_verdict(filesystem, &path, not_kept),
    }
}

/// Passes a list of the hosts taken out that can be read, and by its owner alone, or one that is not here.
fn removed_hosts_verdict(
    directories: &KeptDirectories,
    filesystem: &(impl DoctorFilesystem + NetworkFilesystem),
    network: &Handle,
) -> Verdict {
    match RemovedHosts::of_network(network, directories, filesystem) {
        Err(refusal) => Verdict::Failed(refusal.to_string()),
        Ok(_read) => kept_file_verdict(
            filesystem,
            &directories.removed_hosts_file(network),
            format!("no host taken out of `{}` is listed here", network.as_str()),
        ),
    }
}

/// Passes a file of the members met that its owner alone reads, or one that is not here.
fn members_met_verdict(
    directories: &KeptDirectories,
    filesystem: &impl DoctorFilesystem,
    network: &Handle,
) -> Verdict {
    kept_file_verdict(
        filesystem,
        &directories.met_members_file(network),
        format!("no member met on `{}` is kept here", network.as_str()),
    )
}

/// Passes naming the networks beside the one checked that have files here, and fails naming each place that cannot be looked into beside them.
fn other_networks_verdict(
    named: &NetworkNamed,
    directories: &KeptDirectories,
    filesystem: &impl CardRegistryReader,
    checked: &Handle,
) -> Verdict {
    let NetworksFound {
        mut networks,
        unread,
    } = networks_with_files_here(directories, filesystem);
    networks.remove(checked.as_str());
    let found = if networks.is_empty() {
        String::from("other networks with files here: 0")
    } else {
        let others: Vec<&str> = networks.iter().map(String::as_str).collect();
        format!(
            "other networks with files here: {}; {} to the name of one to check it",
            others.join(", "),
            named.setting_that_names_another()
        )
    };
    if unread.is_empty() {
        return Verdict::Passed(found);
    }
    let told: Vec<String> = unread
        .iter()
        .map(ToString::to_string)
        .chain([found])
        .collect();
    Verdict::Failed(told.join(ITEM_SEPARATOR))
}

/// The names of the networks that have files here, and each place that could not be looked into.
struct NetworksFound {
    networks: BTreeSet<String>,
    unread: Vec<UnreadPlace>,
}

/// Looks for the networks of which a file stands here: the network's own, its owner key, its hosts taken out, its members met, or a card or key.
fn networks_with_files_here(
    directories: &KeptDirectories,
    filesystem: &impl CardRegistryReader,
) -> NetworksFound {
    let mut found = NetworksFound {
        networks: BTreeSet::new(),
        unread: Vec::new(),
    };
    let mut named = BTreeMap::new();
    for directory in directories.directories_of_networks() {
        let entries = match filesystem.read_directory(&directory) {
            Ok(entries) => entries,
            Err(absent) if absent.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(source) => {
                found.unread.push(UnreadPlace {
                    path: directory,
                    source,
                });
                Vec::new()
            }
        };
        named.extend(
            entries
                .iter()
                .filter_map(|entry| network_of_the_entry(entry))
                .map(|network| (network.as_str().to_owned(), network)),
        );
    }
    for (name, network) in named {
        match has_files_here(&network, directories, filesystem) {
            Ok(true) => {
                found.networks.insert(name);
            }
            Ok(false) => {}
            Err(unread) => found.unread.push(unread),
        }
    }
    found
}

/// The network that the file or the directory is named after, none where its name begins with none.
fn network_of_the_entry(entry: &Path) -> Option<Handle> {
    entry.file_name()?.to_str()?.split('.').next()?.parse().ok()
}

/// Whether a file of the network stands here, which a file in the place of its cards directory is not, or the path that could not be looked at.
fn has_files_here(
    network: &Handle,
    directories: &KeptDirectories,
    filesystem: &impl CardRegistryReader,
) -> Result<bool, UnreadPlace> {
    for file in [
        directories.network_config_file(network),
        directories.owner_key_file(network),
        directories.removed_hosts_file(network),
        directories.met_members_file(network),
    ] {
        match filesystem.path_exists(&file) {
            Ok(true) => return Ok(true),
            Ok(false) => {}
            Err(source) => return Err(UnreadPlace { path: file, source }),
        }
    }
    let cards_unread = |source| UnreadPlace {
        path: directories.cards_directory(network),
        source,
    };
    match card_files_of(filesystem, directories, network) {
        Err(no_directory) if no_directory.kind() == io::ErrorKind::NotADirectory => Ok(false),
        Err(source) => Err(cards_unread(source)),
        Ok(cards) => Ok(!cards.is_empty()
            || !key_files_without_a_card_of(filesystem, directories, network)
                .map_err(cards_unread)?
                .is_empty()),
    }
}

/// The end of a line on a missing network: the networks that are here, nothing where none is, or why they cannot be listed.
fn networks_here(directories: &KeptDirectories, filesystem: &impl CardRegistryReader) -> String {
    match configured_networks(directories, filesystem) {
        Ok(networks) if networks.is_empty() => String::new(),
        Ok(networks) => format!("{ITEM_SEPARATOR}networks here: {}", names_of(&networks)),
        Err(failure) => format!("{ITEM_SEPARATOR}{failure}"),
    }
}

/// A card file of the registry, read and validated.
struct RegistryCard {
    file: PathBuf,
    validated: Result<ValidCard, CardFailure>,
}

/// A card of the registry that parses and is usable on the network.
struct ValidCard {
    name: Handle,
    public_key: PublicKey,
}

/// A file or a directory that could not be looked at, with the reason.
struct UnreadPlace {
    path: PathBuf,
    source: io::Error,
}

impl fmt::Display for UnreadPlace {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.path.display(), self.source)
    }
}

/// Reads and validates every card file of the network, in path order.
fn read_registry(
    filesystem: &impl CardRegistryReader,
    directories: &KeptDirectories,
    network: &Handle,
) -> Result<Vec<RegistryCard>, UnreadPlace> {
    let card_files =
        card_files_of(filesystem, directories, network).map_err(|source| UnreadPlace {
            path: directories.cards_directory(network),
            source,
        })?;
    let mut cards: Vec<RegistryCard> = card_files
        .into_iter()
        .map(|file| RegistryCard {
            validated: validate_card_file(filesystem, &file, network),
            file,
        })
        .collect();
    cards.sort_by(|first, second| first.file.cmp(&second.file));
    Ok(cards)
}

/// Reads the card file and keeps what its key file is held against.
fn validate_card_file(
    filesystem: &impl CardRegistryReader,
    file: &Path,
    network: &Handle,
) -> Result<ValidCard, CardFailure> {
    let ReadCard {
        name, public_key, ..
    } = read_card_file(filesystem, file, network)?;
    Ok(ValidCard { name, public_key })
}

/// Requires that the data directory can stand where the cards stand beneath it, which is all that is asked where no card is tried.
fn require_data_directory_of_cards(
    directories: &KeptDirectories,
    filesystem: &impl DirectoryFilesystem,
) -> Result<(), CardFailure> {
    directories
        .data_directory_of_cards()
        .map_or(Ok(()), |data| {
            NeededDirectory {
                named: data.to_path_buf(),
                made_at: data.to_path_buf(),
            }
            .make(filesystem)
        })
}

/// Fails naming each invalid card file, and, where no valid card stands, saying why none can be made or else why the registry cannot be read.
fn cards_verdict(
    registry: &Result<Vec<RegistryCard>, UnreadPlace>,
    require_card_can_be_made: impl FnOnce() -> Result<(), CardFailure>,
) -> Verdict {
    let a_valid_card_stands = registry
        .as_ref()
        .is_ok_and(|cards| cards.iter().any(|card| card.validated.is_ok()));
    let makeable = if a_valid_card_stands {
        Ok(())
    } else {
        require_card_can_be_made()
    };
    let no_card_can_be_made = makeable.as_ref().err().map(|failure| {
        format!(
            "no card can be made here: {}; {}{}",
            failure,
            if failure.names_a_chmod() { "or " } else { "" },
            KeptDirectories::have_cards_elsewhere()
        )
    });
    let (valid, problems) = match registry {
        Ok(cards) => (cards.len(), problems_of(cards)),
        Err(_told_already) if makeable.is_err() => (0, Vec::new()),
        Err(unreadable) => (0, vec![unreadable.to_string()]),
    };
    let failures: Vec<String> = no_card_can_be_made.into_iter().chain(problems).collect();
    Verdict::of_failures(format!("cards valid: {valid}"), &failures)
}

/// What is wrong with each card file that is not valid.
fn problems_of(cards: &[RegistryCard]) -> Vec<String> {
    cards
        .iter()
        .filter_map(|card| card.validated.as_ref().err())
        .map(ToString::to_string)
        .collect()
}

/// Fails naming each sidecar that does not match its card, a sidecar held by a running session matching and a registry closed to the user holding none.
async fn sidecars_verdict(
    directories: &KeptDirectories,
    network: &Handle,
    clock: &dyn MonotonicTime,
    registry: &Result<Vec<RegistryCard>, UnreadPlace>,
) -> Verdict {
    let cards = match registry {
        Ok(cards) => cards.as_slice(),
        Err(unread) if tells_of_a_closed_directory(&unread.source) => &[],
        Err(_unreadable) => {
            return Verdict::Failed(String::from(REGISTRY_UNREAD));
        }
    };
    let valid_cards: Vec<&ValidCard> = cards
        .iter()
        .filter_map(|card| card.validated.as_ref().ok())
        .collect();
    let mut failures = Vec::new();
    for valid in &valid_cards {
        let sidecar = directories.card_sidecar_file(network, &valid.name);
        match claim(&sidecar, valid.public_key.as_bytes(), clock).await {
            Ok(_) | Err(SidecarError::CardHeld) => {}
            Err(SidecarError::LinkedToNothing(link)) => failures.push(link.to_string()),
            Err(problem) => failures.push(format!(
                "{}: {}",
                sidecar.display(),
                key_file_refusal(&problem, directories, network, &valid.name)
            )),
        }
    }
    Verdict::of_failures(
        format!("key files matching: {}", valid_cards.len()),
        &failures,
    )
}

/// Fails naming each key file that stands without its card, with the command of the program that completes it or what keeps one from doing so, a registry closed to the user holding none.
fn lone_keys_verdict(
    directories: &KeptDirectories,
    filesystem: &impl CardRegistryReader,
    network: &Handle,
) -> Verdict {
    let alone = match key_files_without_a_card_of(filesystem, directories, network) {
        Ok(alone) => alone,
        Err(unread) if tells_of_a_closed_directory(&unread) => Vec::new(),
        Err(_unreadable) => return Verdict::Failed(String::from(REGISTRY_UNREAD)),
    };
    let failures: Vec<String> = alone
        .into_iter()
        .map(|key_file| lone_key_failure(directories, network, key_file))
        .collect();
    Verdict::of_failures(String::from("key files without a card: 0"), &failures)
}

/// What is said of a key file that stands without its card.
fn lone_key_failure(directories: &KeptDirectories, network: &Handle, key_file: PathBuf) -> String {
    let name = match card_name_of(&key_file) {
        Ok(name) => name,
        Err(source) => {
            return CardFailure::CardNameRefused {
                path: key_file,
                source,
            }
            .to_string();
        }
    };
    match require_a_card_can_complete(&key_file) {
        Ok(()) => format!(
            "the key file {} stands without its card: `{}` completes it",
            key_file.display(),
            card_making_command(directories, network, &name)
        ),
        Err(refusal) => CreationError::of_a_standing_key(&key_file, refusal).to_string(),
    }
}
