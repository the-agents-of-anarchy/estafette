use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use clap::Args;
use iroh::{PublicKey, RelayUrl};

use crate::cli::card_trial::trial_of_a_card;
use crate::cli::cards::{
    CardFailure, CardRegistryReader, CardsDirectoryArg, NeededDirectory, ReadCard, card_files_of,
    card_making_command, card_name_of, key_file_refusal, key_files_without_a_card_of,
    read_card_file,
};
use crate::cli::handed::INVITATION_VARIABLE;
use crate::cli::keeper::{
    HandedBy, InvitedBesideTheKept, NetworkFrom, NetworkHandedOver, WHICH_NETWORK_WITH_A_KEEPER,
};
use crate::cli::lines::tab_separated_line;
use crate::cli::network::{
    Failure, NetworkAsked, NetworkFilesystem, NetworkFound, NetworkNamed, NetworkToServe,
    NetworkToServeError, SettledNetwork, WorkedOn, configured_networks, names_of, names_owner,
    network_to_serve, owner_key,
};
use crate::cli::observer::{self, Interruption, ObservationStart, ObserverEffects};
use crate::clock::MonotonicTime;
use crate::config::{ConfigError, Host, NetworkConfig};
use crate::dirs::{
    Directories, DirectoryFilesystem, OperatingSystemFilesystem, TrialFilesystem,
    tells_of_a_closed_directory,
};
use crate::event::{Event, ExitStatus};
use crate::handle::Handle;
use crate::keeper::{Keeper, KeeperRefusal};
use crate::keys::render_public_key;
use crate::net::relay_check::{RelayCheck, answer_in_time, relay_failure};
use crate::net::way_to_relays::WayToRelays;
use crate::node::{NodeError, known_host_addresses};
use crate::program::{Program, ToldByAProgram};
use crate::session_keys::{HandedKey, HandedKeyInvalid};
use crate::session_start::reach_of_a_handed_key_without_a_host;
use crate::sidecar::{CreationError, SEED_BYTES, SidecarError, claim, require_a_card_can_complete};
use crate::stream_items::join_all;
use estafette_private_entry::{OWNER_ONLY_FILE_MODE, PERMISSION_BITS_MASK, shell_word};
use estafette_trace::{KEY_VARIABLE, Variable};

/// The permission bits by which others than its owner read a file.
const READ_BITS_OF_GROUP_AND_OTHER: u32 = 0o044;
const ITEM_SEPARATOR: &str = "; ";
const PASSED_WORD: &str = "pass";
const FAILED_WORD: &str = "fail";
/// What a check says that asks for the cards where their directory cannot be read, as the check of the cards tells.
const REGISTRY_UNREAD: &str = "the card registry cannot be read";
/// What the peers check says when its observer saw no member, whether or not one it cannot reach is in the network.
const NOBODY_ELSE_SEEN: &str =
    "nobody else was seen in the network: this passes once an agent has joined and can be reached";

/// How the doctor takes SIGINT: it leaves SIGINT to end the process.
pub const INTERRUPTION: Interruption = Interruption::EndsTheProcess;

/// What the help says of the doctor.
#[must_use]
pub fn help_of_the_command() -> String {
    format!(
        "Check the configuration file permissions, each card and each card's key file, or the key that `{KEY_VARIABLE}` hands in their place, each known relay and the visibility of a peer, print one line per check, and exit {} when any check fails; {WHICH_NETWORK_WITH_A_KEEPER}, and a line of what was handed over stands in place of those of the files",
        u8::from(ExitStatus::DoctorFoundFailedCheck)
    )
}

/// The network whose node the doctor checks, by the name on the command line or by its keeper, and the cards directory.
#[derive(Debug, Clone, Args)]
pub struct DoctorArgs {
    #[command(flatten)]
    pub network: NetworkFrom<Option<Handle>>,
    #[command(flatten)]
    pub cards_directory: CardsDirectoryArg,
}

/// What a session started here would start from, which the doctor judges before one does.
pub struct SessionToCheck {
    pub network: SettledNetwork,
    pub keys: KeysOfASession,
}

/// Where a session started here gets its member's key.
pub enum KeysOfASession {
    /// From `KeyNotHanded`, whether the variable for a key is not set or is set and holds nothing or blanks alone, which the doctor tells and nothing else regards.
    NotHanded { key_variable_is_blank: bool },
    /// From the variable for a key, told by its public key alone.
    Handed(PublicKey),
    /// From nowhere, since the variable for a key holds something else and no session starts.
    NoKey(HandedKeyInvalid),
}

/// Where a session that is handed no key gets one.
#[derive(Clone, Copy)]
enum KeyNotHanded {
    /// From what is kept: the card files of this machine, or the keeper where the command names one.
    OfAKeptMember,
    /// From the session's own run, since neither a file of its network nor a keeper is here to keep a member.
    OfItsRunAlone,
}

impl KeyNotHanded {
    /// Where the key comes from in the network that the files of this machine or an invitation give, one that a session is yet to make having its file then.
    const fn in_the_network(network: &SettledNetwork) -> Self {
        match network {
            SettledNetwork::Existing(served) if !served.has_a_file_here() => Self::OfItsRunAlone,
            SettledNetwork::Existing(_) | SettledNetwork::New(_) => Self::OfAKeptMember,
        }
    }

    /// How a session with the key joins.
    const fn way_of_joining(self) -> &'static str {
        match self {
            Self::OfAKeptMember => "joins as a member that is kept",
            Self::OfItsRunAlone => {
                "joins under a key made for that run alone, so it will be another member after a restart"
            }
        }
    }
}

impl KeysOfASession {
    /// The keys of a session with this environment, where a variable that is empty or holds blanks alone hands none.
    pub fn in_environment(environment: impl Fn(Variable) -> Option<OsString>) -> Self {
        let key_variable_is_set = environment(KEY_VARIABLE).is_some();
        match HandedKey::in_environment(environment) {
            Ok(None) => Self::NotHanded {
                key_variable_is_blank: key_variable_is_set,
            },
            Ok(Some(key)) => Self::Handed(key.public_key()),
            Err(invalid) => Self::NoKey(invalid),
        }
    }

    /// Judges what the variable for a key holds, none where it is not set, and says where a session gets its key without it.
    fn verdict_on_the_variable(&self, not_handed: KeyNotHanded) -> Option<Verdict> {
        match self {
            Self::NotHanded {
                key_variable_is_blank: false,
            } => None,
            Self::NotHanded {
                key_variable_is_blank: true,
            } => Some(Verdict::Passed(format!(
                "`{KEY_VARIABLE}` is set and empty, so no key was handed in by it; a session started here {}",
                not_handed.way_of_joining()
            ))),
            Self::Handed(public_key) => Some(handed_key_shown(public_key)),
            Self::NoKey(invalid) => Some(Verdict::Failed(invalid.to_string())),
        }
    }

    /// Judges whom the session meets in a network that names no host: nobody with a handed key, and else those of its cards directory.
    fn reach_without_a_host(&self) -> Verdict {
        match self {
            Self::NotHanded { .. } | Self::NoKey(_) => Verdict::Passed(sessions_meet_only_here()),
            Self::Handed(_) => Verdict::Failed(reach_of_a_handed_key_without_a_host()),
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

/// A doctor run that could not report, stated for whoever ran it.
#[derive(Debug)]
pub struct DoctorError(io::Error);

impl fmt::Display for DoctorError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "cannot write the result: {}", self.0)
    }
}

impl std::error::Error for DoctorError {}

/// One of the five checks of spec 3.13, that of a network handed over, the one of a handed key, or one of the keeper's own of what else it keeps.
#[derive(Debug, Clone, Copy)]
enum Check {
    ConfigurationFile,
    HandedKey,
    Cards,
    Sidecars,
    KnownRelays,
    VisiblePeer,
    NetworkHandedOver,
    LoneKeys,
    OwnerKey,
    MembersMet,
    OtherNetworks,
    CardsLock,
}

impl Check {
    /// The word that opens the check's line.
    const fn name(self) -> &'static str {
        match self {
            Self::ConfigurationFile => "config",
            Self::HandedKey => "key",
            Self::Cards => "cards",
            Self::Sidecars => "sidecars",
            Self::KnownRelays => "relays",
            Self::VisiblePeer => "peers",
            Self::NetworkHandedOver => "network",
            Self::LoneKeys => "lone-keys",
            Self::OwnerKey => "owner-key",
            Self::MembersMet => "met-members",
            Self::OtherNetworks => "others",
            Self::CardsLock => "cards-lock",
        }
    }
}

/// What a check decided, with the detail printed beside it.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Passed(String),
    Failed(String),
}

impl Verdict {
    /// Passes with the detail when no item failed, else fails listing every failed item.
    fn of_failures(passed_detail: String, failures: &[String]) -> Self {
        if failures.is_empty() {
            Self::Passed(passed_detail)
        } else {
            Self::Failed(failures.join(ITEM_SEPARATOR))
        }
    }
}

/// Prints each check as one line the moment it is decided, and remembers whether any failed.
struct Report<'stream, Stream: Write> {
    stdout: &'stream mut Stream,
    any_failed: bool,
}

impl<'stream, Stream: Write> Report<'stream, Stream> {
    /// A report that has printed nothing and failed nothing.
    const fn new(stdout: &'stream mut Stream) -> Self {
        Self {
            stdout,
            any_failed: false,
        }
    }

    /// Prints the check's line and flushes it, remembering a failed verdict.
    fn record(&mut self, check: Check, verdict: &Verdict) -> Result<(), DoctorError> {
        let (word, detail) = match verdict {
            Verdict::Passed(detail) => (PASSED_WORD, detail),
            Verdict::Failed(detail) => {
                self.any_failed = true;
                (FAILED_WORD, detail)
            }
        };
        let line = tab_separated_line(&[check.name(), word, detail]);
        self.stdout
            .write_all(line.as_bytes())
            .and_then(|()| self.stdout.flush())
            .map_err(DoctorError)
    }

    /// Prints the line on the variable for a key where it is set.
    fn record_the_variable_for_a_key(
        &mut self,
        keys: &KeysOfASession,
        not_handed: KeyNotHanded,
    ) -> Result<(), DoctorError> {
        keys.verdict_on_the_variable(not_handed)
            .map_or(Ok(()), |verdict| self.record(Check::HandedKey, &verdict))
    }

    /// The exit status of the whole report: failure when any check failed.
    const fn exit_status(&self) -> ExitStatus {
        if self.any_failed {
            ExitStatus::DoctorFoundFailedCheck
        } else {
            ExitStatus::Success
        }
    }
}

/// Checks what a session here would start from, printing one line per check, and returns the exit status.
///
/// # Errors
///
/// Returns [`DoctorError`] when the result stream refuses; a failed check is a line and an exit status, not an error.
pub async fn run(
    to_check: &SessionToCheck,
    directories: &Directories,
    filesystem: &(impl DoctorFilesystem + Sync),
    effects: ObserverEffects,
    way_to_relays: &WayToRelays,
    check_relay: RelayCheck,
    stdout: &mut impl Write,
) -> Result<ExitStatus, DoctorError> {
    let mut report = Report::new(stdout);
    report.record(
        Check::ConfigurationFile,
        &networks_file_verdict(
            Program::Estafette,
            directories,
            filesystem,
            &to_check.network,
        ),
    )?;
    report.record_the_variable_for_a_key(
        &to_check.keys,
        KeyNotHanded::in_the_network(&to_check.network),
    )?;
    let served = match &to_check.network {
        SettledNetwork::Existing(served) => served,
        SettledNetwork::New(_first) => {
            match &to_check.keys {
                KeysOfASession::NotHanded { .. } | KeysOfASession::NoKey(_) => {}
                KeysOfASession::Handed(_) => {
                    report.record(Check::KnownRelays, &to_check.keys.reach_without_a_host())?;
                }
            }
            return Ok(report.exit_status());
        }
    };
    let cards_held = match &to_check.keys {
        KeysOfASession::NotHanded { .. } => {
            let cards = CardsSeen::of(
                Program::Estafette,
                served.network(),
                directories,
                filesystem,
                &*effects.fill_seed,
            );
            record_the_checks_of_the_cards(&mut report, &cards, directories, &*effects.monotonic)
                .await?
        }
        KeysOfASession::Handed(_) | KeysOfASession::NoKey(_) => Vec::new(),
    };
    let (relays, hosts) = known_relays_verdict(
        known_relays(served.configuration(directories, filesystem)),
        to_check.keys.reach_without_a_host(),
        way_to_relays,
        &check_relay,
        &*effects.monotonic,
    )
    .await;
    report.record(Check::KnownRelays, &relays)?;
    let nobody_seen = match hosts {
        HostsFound::NoneNamed => match &to_check.keys {
            KeysOfASession::Handed(_) => return Ok(report.exit_status()),
            KeysOfASession::NotHanded { .. } | KeysOfASession::NoKey(_) => {
                NOBODY_ELSE_SEEN.to_owned()
            }
        },
        HostsFound::SomeAnswering if !cards_held.is_empty() => {
            nobody_seen_beside_held_cards(&cards_held)
        }
        HostsFound::NoneAnswering | HostsFound::SomeAnswering => NOBODY_ELSE_SEEN.to_owned(),
    };
    let started =
        observer::join_as_the_doctors_observer(directories, served, effects, filesystem).await;
    finish_with_visible_peer_check(report, started, nobody_seen).await
}

/// Tells of the network handed to a command that names the keeper, then runs those of the five checks of spec 3.13 that read no file, or tells why the keeper gives no network and checks no more.
///
/// # Errors
///
/// Returns [`DoctorError`] when the result stream refuses; a failed check is a line and an exit status, not an error.
pub async fn run_on_what_was_handed(
    handed: Result<NetworkHandedOver, KeeperRefusal>,
    keys: &KeysOfASession,
    keeper: &Keeper,
    effects: ObserverEffects,
    way_to_relays: &WayToRelays,
    check_relay: RelayCheck,
    stdout: &mut impl Write,
) -> Result<ExitStatus, DoctorError> {
    let mut report = Report::new(stdout);
    let network = match handed {
        Ok(network) => network,
        Err(refusal) => {
            report.record(
                Check::NetworkHandedOver,
                &Verdict::Failed(refusal.to_string()),
            )?;
            return Ok(report.exit_status());
        }
    };
    report.record(Check::NetworkHandedOver, &handed_network_verdict(&network))?;
    report.record_the_variable_for_a_key(keys, KeyNotHanded::OfAKeptMember)?;
    let (relays, _hosts) = known_relays_verdict(
        known_relays(Ok(network.config.clone())),
        Verdict::Passed(sessions_meet_only_here()),
        way_to_relays,
        &check_relay,
        &*effects.monotonic,
    )
    .await;
    report.record(Check::KnownRelays, &relays)?;
    let started =
        observer::join_a_network_handed_over_as_the_doctors_observer(network, keeper, effects)
            .await;
    finish_with_visible_peer_check(report, started, NOBODY_ELSE_SEEN.to_owned()).await
}

/// Passes a network handed over, saying what gave it, how many hosts it names and, where two gave it, which hosts come from which.
fn handed_network_verdict(NetworkHandedOver { config, by }: &NetworkHandedOver) -> Verdict {
    let the_invitation = format!("the invitation in {INVITATION_VARIABLE}");
    let (giver, hosts_by_giver) = match by {
        HandedBy::TheKeeper { .. } => (String::from("the keeper"), String::new()),
        HandedBy::TheInvitation(_) => (the_invitation, String::new()),
        HandedBy::Both { invited, .. } => (
            format!("{the_invitation} and by the keeper"),
            told_of_hosts_by_giver(&config.hosts, invited),
        ),
    };
    Verdict::Passed(format!(
        "handed over by {giver}; hosts named: {}{hosts_by_giver}",
        config.hosts.len()
    ))
}

/// Which of the hosts the keeper names and which the invitation alone, and what is told of those that they name at two domains.
fn told_of_hosts_by_giver(hosts: &[Host], invited: &InvitedBesideTheKept) -> String {
    let InvitedBesideTheKept {
        alone_in_the_invitation,
        hosts_not_moved,
    } = invited;
    let kept = hosts
        .iter()
        .filter(|host| !alone_in_the_invitation.contains(host));
    let by_giver = format!(
        "{ITEM_SEPARATOR}by the keeper: {}{ITEM_SEPARATOR}by the invitation alone: {}",
        relays_of(kept),
        relays_of(alone_in_the_invitation)
    );
    match hosts_not_moved {
        Some(not_moved) => format!("{by_giver}{ITEM_SEPARATOR}{not_moved}"),
        None => by_giver,
    }
}

/// The relays of the hosts, or that there is none.
fn relays_of<'host>(hosts: impl IntoIterator<Item = &'host Host>) -> String {
    let relays: Vec<&str> = hosts.into_iter().map(|host| host.relay.as_str()).collect();
    if relays.is_empty() {
        "none".to_owned()
    } else {
        relays.join(", ")
    }
}

/// What one look at a network's cards found, and what the program says of them.
struct CardsSeen {
    program: Program,
    network: Handle,
    registry: Result<Vec<RegistryCard>, RegistryUnreadable>,
    verdict: Verdict,
}

impl CardsSeen {
    /// Looks at the network's cards, and where none can be used tries whether one can be made.
    fn of(
        program: Program,
        network: &Handle,
        directories: &Directories,
        filesystem: &impl DoctorFilesystem,
        fill_seed: &(dyn Fn(&mut [u8; SEED_BYTES]) + Send + Sync),
    ) -> Self {
        let registry = read_registry(filesystem, directories, network);
        let verdict = cards_verdict(program, &registry, directories, || {
            trial_of_a_card(directories, filesystem, network, fill_seed)
                .unwrap_or_else(|| require_data_directory_of_cards(directories, filesystem))
        });
        Self {
            program,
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
        directories: &Directories,
        filesystem: &impl DoctorFilesystem,
        fill_seed: &(dyn Fn(&mut [u8; SEED_BYTES]) + Send + Sync),
    ) -> Self {
        let network = &found.network();
        Self {
            found,
            cards: CardsSeen::of(Program::Keeper, network, directories, filesystem, fill_seed),
            lone_keys: lone_keys_verdict(Program::Keeper, directories, filesystem, network),
            lock_not_given: lock_not_given.map(|reason| {
                Verdict::Failed(format!(
                    "{reason}, so no member can be made there: {}",
                    directories.have_cards_elsewhere()
                ))
            }),
        }
    }
}

/// Runs the keeper's checks, a line each: those of `run` that read files, then those of what else is kept, whether or not the network's file stands.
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
    directories: &Directories,
    filesystem: &(impl DoctorFilesystem + NetworkFilesystem + Sync),
    clock: &dyn MonotonicTime,
    stdout: &mut impl Write,
) -> Result<ExitStatus, DoctorError> {
    let mut report = Report::new(stdout);
    let network = &cards.network;
    report.record(
        Check::ConfigurationFile,
        &kept_network_verdict(directories, filesystem, found),
    )?;
    record_the_checks_of_the_cards(&mut report, &cards, directories, clock).await?;
    if let Some(verdict) = lock_not_given {
        report.record(Check::CardsLock, &verdict)?;
    }
    for (check, verdict) in [
        (Check::LoneKeys, lone_keys),
        (
            Check::OwnerKey,
            owner_key_verdict(Program::Keeper, directories, filesystem, network),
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

/// Records the checks of the network's cards and of the keys beside them, and names the cards that running sessions hold.
async fn record_the_checks_of_the_cards(
    report: &mut Report<'_, impl Write>,
    CardsSeen {
        program,
        network,
        registry,
        verdict,
    }: &CardsSeen,
    directories: &Directories,
    clock: &dyn MonotonicTime,
) -> Result<Vec<Handle>, DoctorError> {
    report.record(Check::Cards, verdict)?;
    let (sidecars, cards_held) =
        sidecars_verdict(*program, directories, network, clock, registry).await;
    report.record(Check::Sidecars, &sidecars)?;
    Ok(cards_held)
}

/// What the peers check says when its observer saw no member though a host answers and these cards are held here.
fn nobody_seen_beside_held_cards(cards_held: &[Handle]) -> String {
    format!(
        "nobody else was seen in the network, though running sessions here hold its cards: {}. One that was started before the network had its first host keeps to this machine until it is started again; any other joins by itself once it reaches a host, so run this again in half a minute",
        names_of(cards_held)
    )
}

/// Records the peers check from the started observation, saying the words given when nobody was seen, and returns the exit status of the whole report.
async fn finish_with_visible_peer_check(
    mut report: Report<'_, impl Write>,
    started: ObservationStart,
    nobody_seen: String,
) -> Result<ExitStatus, DoctorError> {
    report.record(
        Check::VisiblePeer,
        &visible_peer_verdict(started, nobody_seen).await,
    )?;
    Ok(report.exit_status())
}

/// The network to check: the one a command is to serve by what it was told, or, where no network is here yet, the one the first session makes, which the command may name.
///
/// # Errors
///
/// Returns [`NetworkToServeError`] naming what the operator must change.
pub fn network_to_check(
    asked: NetworkAsked,
    directories: &Directories,
    filesystem: &(impl NetworkFilesystem + CardRegistryReader),
    record: &dyn Fn(Event),
) -> Result<SettledNetwork, NetworkToServeError> {
    if let NetworkAsked {
        command,
        named: Some(named),
        handed: None,
    } = &asked
    {
        let unnamed = NetworkAsked {
            command: *command,
            named: None,
            handed: None,
        };
        if let Ok(SettledNetwork::New(first)) =
            network_to_serve(unnamed, directories, filesystem, record)
            && first == *named
        {
            return Ok(SettledNetwork::New(first));
        }
    }
    network_to_serve(asked, directories, filesystem, record)
}

/// What is said of the network's file, or that no network is here yet.
fn networks_file_verdict(
    program: Program,
    directories: &Directories,
    filesystem: &impl DoctorFilesystem,
    to_check: &SettledNetwork,
) -> Verdict {
    match to_check {
        SettledNetwork::Existing(served) => {
            configuration_file_verdict(program, directories, filesystem, served)
        }
        SettledNetwork::New(first) => no_network_yet(first),
    }
}

/// What the keeper says of the network it found, which fails where the variable names it and it is not here, since every other verb is refused then.
fn kept_network_verdict(
    directories: &Directories,
    filesystem: &impl DoctorFilesystem,
    found: &NetworkFound,
) -> Verdict {
    match found {
        NetworkFound::ToWorkOn(WorkedOn::Standing(network)) => standing_network_verdict(
            Program::Keeper,
            directories,
            filesystem,
            &NetworkToServe::configured_here(network.clone()),
        ),
        NetworkFound::ToWorkOn(WorkedOn::InvitedOnly(invited)) => match invited.closed {
            None => Verdict::Passed(invited.to_string()),
            Some(_) => Verdict::Failed(invited.to_string()),
        },
        NetworkFound::ToWorkOn(WorkedOn::NoneYet) => no_network_yet(&found.network()),
        NetworkFound::NamedAndMissing { network, refusal } => Verdict::Failed(format!(
            "{}{ITEM_SEPARATOR}until {} every other verb is refused, `create` too where a line below names it",
            told_of_an_unread_file(Program::Keeper, directories, filesystem, refusal),
            if is_of_a_missing_file(refusal) {
                "it is here".to_owned()
            } else {
                format!("the file of {} can be looked for", network.as_str())
            }
        )),
    }
}

/// What is said of the file of a network that stands here, which fails too where it holds no network.
fn standing_network_verdict(
    program: Program,
    directories: &Directories,
    filesystem: &impl DoctorFilesystem,
    served: &NetworkToServe,
) -> Verdict {
    let verdict = configuration_file_verdict(program, directories, filesystem, served);
    let Err(refusal) = served.configuration(directories, filesystem) else {
        return verdict;
    };
    match (verdict, &refusal) {
        (Verdict::Failed(fault), ConfigError::Read { .. }) => Verdict::Failed(fault),
        (Verdict::Failed(fault), _) => Verdict::Failed(format!(
            "{fault}{ITEM_SEPARATOR}{}",
            refusal.told_by(program)
        )),
        (Verdict::Passed(_), _) => Verdict::Failed(refusal.told_by(program).to_string()),
    }
}

/// Passes a machine that no session has joined from yet, naming the network the first one makes.
fn no_network_yet(first: &Handle) -> Verdict {
    Verdict::Passed(format!(
        "no network is here yet: the first session that joins makes `{}`",
        first.as_str()
    ))
}

/// Passes only a configuration file whose permissions are the owner-only mode, or none where the network is served from memory, naming the networks here beside one that is missing.
fn configuration_file_verdict(
    program: Program,
    directories: &Directories,
    filesystem: &impl DoctorFilesystem,
    served: &NetworkToServe,
) -> Verdict {
    let path = &directories.network_config_file(served.network());
    match filesystem.permission_bits(path) {
        Ok(bits) => owner_only_file_verdict(path, bits),
        Err(_not_there_to_read) if served.is_held_in_memory() => Verdict::Passed(format!(
            "{} cannot be written: the network is held in memory alone",
            path.display()
        )),
        Err(source) => Verdict::Failed(told_of_an_unread_file(
            program,
            directories,
            filesystem,
            &ConfigError::Read {
                path: path.to_owned(),
                source,
            },
        )),
    }
}

/// What is said of a network's file that was not read, with the networks here where it is missing.
fn told_of_an_unread_file(
    program: Program,
    directories: &Directories,
    filesystem: &impl CardRegistryReader,
    refusal: &ConfigError,
) -> String {
    let networks_beside = if is_of_a_missing_file(refusal) {
        networks_here(program, directories, filesystem)
    } else {
        String::new()
    };
    format!("{}{networks_beside}", refusal.told_by(program))
}

/// Whether the refusal is that of a file which is not here.
fn is_of_a_missing_file(refusal: &ConfigError) -> bool {
    matches!(
        refusal,
        ConfigError::Read { source, .. } if source.kind() == io::ErrorKind::NotFound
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
    program: Program,
    directories: &Directories,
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
        Err(refused) => Verdict::Failed(refused.told_by(program).to_string()),
        Ok(owner)
            if names_owner(
                &directories.network_config_file(network),
                &owner,
                filesystem,
            ) == Some(false) =>
        {
            Verdict::Failed(format!(
                "{} is not the owner key of the network `{}` here, so no session accepts a host that it certifies: move it to another place and keep it, since its own network gets no host without it",
                path.display(),
                network.as_str()
            ))
        }
        Ok(_the_networks) => kept_file_verdict(filesystem, &path, not_kept),
    }
}

/// Passes a file of the members met that its owner alone reads, or one that is not here.
fn members_met_verdict(
    directories: &Directories,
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
    directories: &Directories,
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
    unread: Vec<RegistryUnreadable>,
}

/// Looks for the networks of which a file stands here: the network's own, its owner key, its members met, or a card or key.
fn networks_with_files_here(
    directories: &Directories,
    filesystem: &impl CardRegistryReader,
) -> NetworksFound {
    let mut found = NetworksFound {
        networks: BTreeSet::new(),
        unread: Vec::new(),
    };
    for directory in directories.directories_of_networks() {
        let entries = match filesystem.read_directory(&directory) {
            Ok(entries) => entries,
            Err(absent) if absent.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(source) => {
                found.unread.push(RegistryUnreadable { directory, source });
                Vec::new()
            }
        };
        for entry in entries {
            let Some(network) = network_of_the_entry(&entry) else {
                continue;
            };
            match has_files_here(&network, directories, filesystem) {
                Ok(true) => {
                    found.networks.insert(network.as_str().to_owned());
                }
                Ok(false) => {}
                Err(source) => found.unread.push(RegistryUnreadable {
                    directory: entry,
                    source,
                }),
            }
        }
    }
    found
}

/// The network that the file or the directory is named after, none where its name begins with none.
fn network_of_the_entry(entry: &Path) -> Option<Handle> {
    entry.file_name()?.to_str()?.split('.').next()?.parse().ok()
}

/// Whether a file of the network stands here, which a file in the place of its cards directory is not.
fn has_files_here(
    network: &Handle,
    directories: &Directories,
    filesystem: &impl CardRegistryReader,
) -> io::Result<bool> {
    for file in [
        directories.network_config_file(network),
        directories.owner_key_file(network),
        directories.met_members_file(network),
    ] {
        if filesystem.path_exists(&file)? {
            return Ok(true);
        }
    }
    match card_files_of(filesystem, directories, network) {
        Err(no_directory) if no_directory.kind() == io::ErrorKind::NotADirectory => Ok(false),
        Err(unread) => Err(unread),
        Ok(cards) => Ok(!cards.is_empty()
            || !key_files_without_a_card_of(filesystem, directories, network)?.is_empty()),
    }
}

/// The end of a line on a missing network: the networks that are here, nothing where none is, or why they cannot be listed.
fn networks_here(
    program: Program,
    directories: &Directories,
    filesystem: &impl CardRegistryReader,
) -> String {
    match configured_networks(directories, filesystem) {
        Ok(networks) if networks.is_empty() => String::new(),
        Ok(networks) => format!("{ITEM_SEPARATOR}networks here: {}", names_of(&networks)),
        Err(failure) => format!("{ITEM_SEPARATOR}{}", failure.told_by(program)),
    }
}

/// Passes a handed key, showing the public key as a listed card's is shown.
fn handed_key_shown(public_key: &PublicKey) -> Verdict {
    Verdict::Passed(format!(
        "a session started here is handed its key by `{KEY_VARIABLE}`; its public key is {}",
        render_public_key(public_key)
    ))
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

/// The cards directory that could not be read, with the reason.
struct RegistryUnreadable {
    directory: PathBuf,
    source: io::Error,
}

impl fmt::Display for RegistryUnreadable {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.directory.display(), self.source)
    }
}

/// Reads and validates every card file of the network, in path order.
fn read_registry(
    filesystem: &impl CardRegistryReader,
    directories: &Directories,
    network: &Handle,
) -> Result<Vec<RegistryCard>, RegistryUnreadable> {
    let card_files =
        card_files_of(filesystem, directories, network).map_err(|source| RegistryUnreadable {
            directory: directories.cards_directory(network),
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
    directories: &Directories,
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
    program: Program,
    registry: &Result<Vec<RegistryCard>, RegistryUnreadable>,
    directories: &Directories,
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
            failure.told_by(program),
            if failure.names_a_chmod() { "or " } else { "" },
            directories.have_cards_elsewhere()
        )
    });
    let (valid, problems) = match registry {
        Ok(cards) => (cards.len(), problems_of(program, cards)),
        Err(_told_already) if makeable.is_err() => (0, Vec::new()),
        Err(unreadable) => (0, vec![unreadable.to_string()]),
    };
    let failures: Vec<String> = no_card_can_be_made.into_iter().chain(problems).collect();
    Verdict::of_failures(format!("cards valid: {valid}"), &failures)
}

/// What is wrong with each card file that is not valid.
fn problems_of(program: Program, cards: &[RegistryCard]) -> Vec<String> {
    cards
        .iter()
        .filter_map(|card| card.validated.as_ref().err())
        .map(|failure| failure.told_by(program).to_string())
        .collect()
}

/// Fails naming each sidecar that does not match its card, a sidecar held by a running session matching and a registry closed to the user holding none, and names the cards so held.
async fn sidecars_verdict(
    program: Program,
    directories: &Directories,
    network: &Handle,
    clock: &dyn MonotonicTime,
    registry: &Result<Vec<RegistryCard>, RegistryUnreadable>,
) -> (Verdict, Vec<Handle>) {
    let cards = match registry {
        Ok(cards) => cards.as_slice(),
        Err(unread) if tells_of_a_closed_directory(&unread.source) => &[],
        Err(_unreadable) => {
            let unread = Verdict::Failed(String::from(REGISTRY_UNREAD));
            return (unread, Vec::new());
        }
    };
    let valid_cards: Vec<&ValidCard> = cards
        .iter()
        .filter_map(|card| card.validated.as_ref().ok())
        .collect();
    let mut failures = Vec::new();
    let mut held = Vec::new();
    for valid in &valid_cards {
        let sidecar = directories.card_sidecar_file(network, &valid.name);
        match claim(&sidecar, valid.public_key.as_bytes(), clock).await {
            Ok(_) => {}
            Err(SidecarError::CardHeld) => held.push(valid.name.clone()),
            Err(problem) => failures.push(format!(
                "{}: {}",
                sidecar.display(),
                key_file_refusal(program, &problem, directories, network, &valid.name)
            )),
        }
    }
    let verdict = Verdict::of_failures(
        format!("key files matching: {}", valid_cards.len()),
        &failures,
    );
    (verdict, held)
}

/// Fails naming each key file that stands without its card, with the command of the program that completes it or what keeps one from doing so, a registry closed to the user holding none.
fn lone_keys_verdict(
    program: Program,
    directories: &Directories,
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
        .map(|key_file| lone_key_failure(program, directories, network, key_file))
        .collect();
    Verdict::of_failures(String::from("key files without a card: 0"), &failures)
}

/// What is said of a key file that stands without its card.
fn lone_key_failure(
    program: Program,
    directories: &Directories,
    network: &Handle,
    key_file: PathBuf,
) -> String {
    let name = match card_name_of(&key_file) {
        Ok(name) => name,
        Err(source) => {
            return CardFailure::CardNameRefused {
                path: key_file,
                source,
            }
            .told_by(program)
            .to_string();
        }
    };
    match require_a_card_can_complete(&key_file) {
        Ok(()) => format!(
            "the key file {} stands without its card: `{}` completes it",
            key_file.display(),
            card_making_command(program, directories, network, &name)
        ),
        Err(refusal) => CreationError::StandingKeyUnusable {
            path: key_file,
            refusal,
        }
        .told_by(program)
        .to_string(),
    }
}

/// What the relays check found of the hosts that the network names.
enum HostsFound {
    NoneNamed,
    /// None answered as a relay, or the known relays could not be read.
    NoneAnswering,
    SomeAnswering,
}

/// Gives the given verdict where the network names no host, else passes when every known relay answers and fails naming each that does not, with the way taken, and tells which hosts were found.
async fn known_relays_verdict(
    known: Result<BTreeSet<RelayUrl>, KnownRelaysUnreadable>,
    without_a_host: Verdict,
    way_to_relays: &WayToRelays,
    check_relay: &RelayCheck,
    clock: &dyn MonotonicTime,
) -> (Verdict, HostsFound) {
    let relays = match known {
        Ok(relays) => relays,
        Err(refusal) => {
            return (
                Verdict::Failed(refusal.to_string()),
                HostsFound::NoneAnswering,
            );
        }
    };
    if relays.is_empty() {
        return (without_a_host, HostsFound::NoneNamed);
    }
    let web_proxy = way_to_relays.web_proxy_to(&relays);
    let answers = join_all(
        relays
            .iter()
            .map(|relay| answer_in_time(check_relay, relay.clone(), web_proxy, clock)),
    )
    .await;
    let mut failures: Vec<String> = relays
        .iter()
        .zip(answers)
        .filter_map(|(relay, answer)| relay_failure(relay, answer.as_ref()))
        .collect();
    let hosts = if failures.len() < relays.len() {
        HostsFound::SomeAnswering
    } else {
        HostsFound::NoneAnswering
    };
    let way_taken = web_proxy.map_or_else(
        || String::from("directly"),
        |web_proxy| format!("through {web_proxy}"),
    );
    if !failures.is_empty() {
        failures.push(format!("tried {way_taken}"));
        failures.extend(
            way_to_relays
                .authorities_unread()
                .iter()
                .map(|cause| format!("certificate authorities not read: {cause}")),
        );
    }
    let verdict = Verdict::of_failures(
        format!("relays answering: {}, reached {way_taken}", relays.len()),
        &failures,
    );
    (verdict, hosts)
}

/// What the relays check says of a network that names no host, which works between the sessions here.
fn sessions_meet_only_here() -> String {
    format!(
        "the network names no host, so its sessions meet only here. To meet sessions elsewhere, join their network by its invitation (`{INVITATION_VARIABLE}`, or {}), or give this one a host",
        Program::Estafette.join_network_command()
    )
}

/// The relays of the known hosts of the configuration.
fn known_relays(
    configuration: Result<NetworkConfig, ConfigError>,
) -> Result<BTreeSet<RelayUrl>, KnownRelaysUnreadable> {
    let config = configuration.map_err(KnownRelaysUnreadable::Configuration)?;
    let hosts = known_host_addresses(&config).map_err(KnownRelaysUnreadable::Host)?;
    Ok(hosts.into_iter().map(|host| host.relay).collect())
}

/// Why the known relays could not be read from the network configuration.
#[derive(Debug)]
enum KnownRelaysUnreadable {
    Configuration(ConfigError),
    Host(NodeError),
}

impl fmt::Display for KnownRelaysUnreadable {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Configuration(source) => source.tell(Program::Estafette, formatter),
            Self::Host(source) => write!(formatter, "{source}"),
        }
    }
}

/// The doctor's verdict on its started observation: failed when its topic failed, or in the words given when it saw no peer.
async fn visible_peer_verdict(started: ObservationStart, nobody_seen: String) -> Verdict {
    let counted = match started {
        Ok(observation) => Box::pin(observer::count_peers_seen(observation)).await,
        Err(refusal) => Err(refusal),
    };
    match counted {
        Ok(0) => Verdict::Failed(nobody_seen),
        Ok(peers) => Verdict::Passed(format!("peers seen by the observer: {peers}")),
        Err(refusal) => Verdict::Failed(refusal.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::net::Ipv4Addr;
    use std::net::SocketAddr;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use iroh::dns::DnsResolver;
    use iroh::{EndpointAddr, SecretKey};
    #[cfg(feature = "relay")]
    use iroh_relay::server::AllowAll;
    use iroh_relay::tls::{CaTlsConfig, default_provider};
    use rustls::server::ResolvesServerCertUsingSni;
    use tokio::net::{TcpListener, TcpSocket};
    use tokio::sync::mpsc::UnboundedReceiver;
    use tokio_rustls::TlsAcceptor;

    use super::*;
    use crate::cli::observer::ObserverEffects;
    use crate::cli::observer::tests::{
        LAGGED_TOPIC_MESSAGE, LaggedObservation, SPEC_OBSERVER_WAIT, lagged_observation,
        outcome_after_the_topic_failure,
    };
    use crate::clock::{MonotonicTime, RuntimeClock, later_by};
    use crate::config::{Host, HostOrigin, NetworkConfig};
    use crate::crypto::{KEY_LEN, NetworkKeys, NetworkSecret};
    use crate::dirs::CardsDirectoryOverride;
    use crate::dirs::scratch::create_private_directory_of_this_process;
    use crate::event::test_fixtures::ENTRY_CREATED;
    use crate::handle::AnnouncedHandle;
    use crate::inbox::socket::{InboxSocket, ProcessTable};
    use crate::keys::render_public_key;
    use crate::net::endpoint::NodeEndpoint;
    use crate::net::relay_check::{RelayAnswer, relay_check_as_a_member};
    use crate::node::{Identity, MembersHere, Network, Node, NodeEffects};
    use crate::received_files::ReceivedFiles;
    use crate::sidecar::{SEED_BYTES, SIDECAR_READ_LIMIT_BYTES, create_card};
    use crate::test_clocks::StandingClock;
    #[cfg(feature = "relay")]
    use crate::test_relays::https_relay;
    use crate::test_relays::{
        LOOPBACK_NAME, every_relay_answers, https_url_at, web_server_certified_for,
    };
    use crate::test_waits::{
        OrFailTheTest, PROBE_NONCE, RecordedEvent, TOPIC_JOINED, WaitMissed, answered_within,
        next_recorded_among, record_dropping_every_event, recorded_events, secret_key,
        wall_clock_ms,
    };
    use crate::wire::Nonce;
    use estafette_trace::Variable;

    const SPEC_FIELD_SEPARATOR: char = '\t';
    const PEERS_CHECK_NAME: &str = "peers";
    const FAILED_VERDICT_WORD: &str = "fail";
    const NETWORK_NAME: &str = "lab";
    const NETWORK_SECRET: [u8; KEY_LEN] = [33; KEY_LEN];
    const OWNER_SEED: u8 = 60;
    const MEMBER_SEED: u8 = 61;
    const OBSERVER_SEED: u8 = 70;
    const MEMBER_HANDLE: &str = "amy";
    const MEMBER_PUBLIC: &[u8] = br#"{"role":"member"}"#;
    const LIVE_RELAY: &str = "https://relay.estafette.invalid/";
    const SECOND_RELAY: &str = "https://relay-two.estafette.invalid/";
    const SHARING_HOST_SEED: u8 = 80;
    const SECOND_RELAY_HOST_SEED: u8 = 81;
    const THIRD_CARD_NAME: &str = "kit";
    const THIRD_CARD_SEED: [u8; SEED_BYTES] = [93; SEED_BYTES];
    const INVALID_CARD_NAME: &str = "bad";
    const CARD_NAME: &str = "zed";
    const CARD_SEED: [u8; SEED_BYTES] = [90; SEED_BYTES];
    const OTHER_CARD_NAME: &str = "ned";
    const OTHER_CARD_SEED: [u8; SEED_BYTES] = [91; SEED_BYTES];
    const UNRELATED_SEED: [u8; SEED_BYTES] = [92; SEED_BYTES];

    struct EveryProcessRuns;

    impl ProcessTable for EveryProcessRuns {
        fn is_known_to_run(&self, _process_id: u32) -> bool {
            true
        }
    }

    const DOCTOR_TESTS_AT_ONCE_ON_GITHUBS_RUNNER: std::num::NonZeroUsize =
        std::num::NonZeroUsize::MIN;
    static LAB_SLOTS: std::sync::LazyLock<tokio::sync::Semaphore> =
        std::sync::LazyLock::new(|| {
            crate::test_slots::slots_of_this_machine(DOCTOR_TESTS_AT_ONCE_ON_GITHUBS_RUNNER)
        });

    struct Lab {
        root: PathBuf,
        directories: Arc<Directories>,
        member: Option<(Node, EndpointAddr)>,
        _slot: tokio::sync::SemaphorePermit<'static>,
    }

    fn network_keys() -> NetworkKeys {
        NetworkKeys::derive(&NetworkSecret::from_bytes(NETWORK_SECRET))
    }

    fn configured_host(seed: u8, relay: &str) -> Host {
        Host {
            id: crate::wire::WirePublicKey::from(secret_key(seed).public()),
            relay: relay.to_owned(),
            ts: None,
            origin: HostOrigin::Configured,
        }
    }

    fn network_config_with_three_hosts_on_two_relays() -> NetworkConfig {
        NetworkConfig {
            secret: data_encoding::HEXLOWER.encode(&NETWORK_SECRET),
            owner: render_public_key(&secret_key(OWNER_SEED).public()),
            hosts: vec![
                configured_host(MEMBER_SEED, LIVE_RELAY),
                configured_host(SHARING_HOST_SEED, LIVE_RELAY),
                configured_host(SECOND_RELAY_HOST_SEED, SECOND_RELAY),
            ],
        }
    }

    async fn bind_endpoint(seed: u8) -> NodeEndpoint {
        NodeEndpoint::bind(
            secret_key(seed),
            *network_keys().gate_key(),
            crate::net::way_to_relays::WayOut::default(),
            |nonce: &mut [u8; KEY_LEN]| *nonce = [OBSERVER_SEED; KEY_LEN],
            |_ignored| {},
            crate::net::direct::tests::unrecorded_register(),
            crate::net::placement::EndpointPlacement::default(),
        )
        .await
        .unwrap()
    }

    impl Lab {
        async fn healthy(tag: &str) -> Self {
            Self::healthy_holding(Self::slot().await, tag).await
        }

        async fn slot() -> tokio::sync::SemaphorePermit<'static> {
            LAB_SLOTS.acquire().await.unwrap()
        }

        async fn healthy_holding(slot: tokio::sync::SemaphorePermit<'static>, tag: &str) -> Self {
            Self::without_peers_holding(slot, tag).start_member().await
        }

        async fn without_peers(tag: &str) -> Self {
            Self::without_peers_holding(Self::slot().await, tag)
        }

        fn without_peers_holding(slot: tokio::sync::SemaphorePermit<'static>, tag: &str) -> Self {
            let root = crate::this_process_directory::fresh_directory_of_this_process_in(
                &std::env::temp_dir(),
                &format!("u28-{tag}"),
            )
            .unwrap();
            let base = root.clone();
            let environment = move |variable: Variable| match variable.name() {
                "XDG_CONFIG_HOME" => Some(base.join("c").into_os_string()),
                "XDG_DATA_HOME" => Some(base.join("d").into_os_string()),
                "XDG_RUNTIME_DIR" => Some(base.join("r").into_os_string()),
                _ => None::<OsString>,
            };
            let directories = Directories::establish(
                environment,
                &OperatingSystemFilesystem::of_this_process().unwrap(),
                CardsDirectoryOverride::Offered(None),
            )
            .unwrap();
            let lab = Self {
                root,
                directories: Arc::new(directories),
                member: None,
                _slot: slot,
            };
            lab.write_config();
            lab.write_card(CARD_NAME, CARD_SEED);
            lab.write_card(OTHER_CARD_NAME, OTHER_CARD_SEED);
            lab.write_card(THIRD_CARD_NAME, THIRD_CARD_SEED);
            lab
        }

        fn config_path(&self) -> PathBuf {
            self.directories
                .network_config_file(&NETWORK_NAME.parse().unwrap())
        }

        fn write_config(&self) {
            let path = self.config_path();
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            network_config_with_three_hosts_on_two_relays().write_over(&path);
        }

        /// Writes the network file anew with one host, at the relay.
        fn name_the_relay_alone(&self, relay: &RelayUrl) {
            self.name_the_hosts(vec![configured_host(MEMBER_SEED, relay.as_str())]);
        }

        /// Writes the network file anew with no host.
        fn name_no_host(&self) {
            self.name_the_hosts(Vec::new());
        }

        /// Writes the network file anew with these hosts alone.
        fn name_the_hosts(&self, hosts: Vec<Host>) {
            let config = NetworkConfig {
                hosts,
                ..network_config_with_three_hosts_on_two_relays()
            };
            let text = config.validated_text(&self.config_path()).unwrap();
            fs::write(self.config_path(), text).unwrap();
        }

        fn write_card(&self, name: &str, seed: [u8; SEED_BYTES]) {
            let cards = self
                .directories
                .cards_directory(&NETWORK_NAME.parse().unwrap());
            create_private_directory_of_this_process(&cards).unwrap();
            create_card(
                &self
                    .directories
                    .card_file(&NETWORK_NAME.parse().unwrap(), &name.parse().unwrap()),
                &self
                    .directories
                    .card_sidecar_file(&NETWORK_NAME.parse().unwrap(), &name.parse().unwrap()),
                &name.parse().unwrap(),
                seed,
            )
            .unwrap();
        }

        async fn start_member(mut self) -> Self {
            let endpoint = bind_endpoint(MEMBER_SEED).await;
            let address = endpoint.endpoint().addr();
            endpoint.replace_address(address.clone());
            let inbox = Arc::new(
                InboxSocket::start(
                    &self.directories,
                    u32::from(MEMBER_SEED),
                    &EveryProcessRuns,
                    Arc::new(RuntimeClock),
                    |_failure| {},
                )
                .unwrap(),
            );
            let node = Node::start(
                endpoint,
                Identity {
                    card_key: secret_key(MEMBER_SEED),
                    requested_handle: MEMBER_HANDLE.parse::<AnnouncedHandle>().unwrap(),
                    public: crate::card::PublicMapping::of(MEMBER_PUBLIC),
                },
                Network::new(
                    NetworkConfig {
                        hosts: Vec::new(),
                        ..network_config_with_three_hosts_on_two_relays()
                    },
                    self.root.join("member-network.toml"),
                )
                .unwrap(),
                MembersHere::default(),
                NodeEffects {
                    network_files: OperatingSystemFilesystem::of_this_process().unwrap(),
                    clock: Arc::new(wall_clock_ms),
                    monotonic: Arc::new(RuntimeClock),
                    fill_probe_nonce: Arc::new(|nonce: &mut Nonce| *nonce = PROBE_NONCE),
                    report: record_dropping_every_event(),
                    inbox,
                    received_files: ReceivedFiles::in_runtime_directory(
                        Directories::clone(&self.directories),
                        OperatingSystemFilesystem::of_this_process().unwrap(),
                    ),
                    probe_relay: every_relay_answers(),
                    doctor: crate::errors::tests::doctor_of_the_default_cards(NETWORK_NAME),
                },
            )
            .await
            .unwrap();
            self.member = Some((node, address));
            self
        }

        fn effects(&self) -> (ObserverEffects, RelayCheck) {
            let member_addresses: Vec<EndpointAddr> = self
                .member
                .iter()
                .map(|(_node, address)| address.clone())
                .collect();
            let effects = ObserverEffects {
                network_files: OperatingSystemFilesystem::of_this_process().unwrap(),
                clock: Arc::new(wall_clock_ms),
                monotonic: Arc::new(RuntimeClock),
                fill_seed: Arc::new(|seed| *seed = [OBSERVER_SEED; SEED_BYTES]),
                read_registry_keys: Arc::new(|_network| Ok(Vec::new())),
                bind_endpoint: Box::new(move |key, gate_key, relays, monotonic, _placement| {
                    Box::pin(async move {
                        let endpoint = NodeEndpoint::bind(
                            key,
                            gate_key,
                            crate::net::way_to_relays::WayOut {
                                relays,
                                way_to_relays: Arc::default(),
                            },
                            |nonce: &mut [u8; KEY_LEN]| *nonce = [OBSERVER_SEED; KEY_LEN],
                            |_ignored| {},
                            crate::net::direct::HeldConnections::new(
                                monotonic,
                                crate::net::direct::tests::dropping_transport(),
                            ),
                            crate::net::placement::EndpointPlacement::default(),
                        )
                        .await?;
                        for address in member_addresses {
                            endpoint.replace_address(address);
                        }
                        Ok(endpoint)
                    })
                }),
                report: record_dropping_every_event(),
                interrupted: Box::pin(std::future::pending()),
            };
            (effects, every_relay_answers())
        }

        async fn diagnose(&self) -> (ExitStatus, Vec<String>) {
            let (effects, check_relay) = self.effects();
            self.diagnose_with(effects, check_relay).await
        }

        async fn diagnose_with(
            &self,
            effects: ObserverEffects,
            check_relay: RelayCheck,
        ) -> (ExitStatus, Vec<String>) {
            let mut output = Vec::new();
            let status = run(
                &SessionToCheck {
                    network: SettledNetwork::Existing(NetworkToServe::configured_here(
                        NETWORK_NAME.parse().unwrap(),
                    )),
                    keys: KeysOfASession::NotHanded {
                        key_variable_is_blank: false,
                    },
                },
                &self.directories,
                &OperatingSystemFilesystem::of_this_process().unwrap(),
                effects,
                &Arc::<WayToRelays>::default(),
                check_relay,
                &mut output,
            )
            .await
            .unwrap();
            let lines = String::from_utf8(output)
                .unwrap()
                .lines()
                .map(str::to_owned)
                .collect();
            (status, lines)
        }
    }

    impl Drop for Lab {
        fn drop(&mut self) {
            crate::scratch_removal::remove_when_the_test_ends(&self.root);
        }
    }

    fn line_of_check<'a>(lines: &'a [String], check: &str) -> &'a str {
        lines
            .iter()
            .find(|line| line.starts_with(&format!("{check}\t")))
            .unwrap_or_else(|| panic!("no line for the {check} check in {lines:?}"))
    }

    #[tokio::test]
    async fn spec_3_13_doctor_fails_a_config_file_of_other_permissions_than_0600_with_the_command_that_mends_it_and_exits_3()
     {
        let lab = Lab::healthy("loose-config").await;
        let config = lab.config_path();
        for (mode, found) in [
            (0o640, "0640, so others can read it"),
            (0o604, "0604, so others can read it"),
            (0o620, "0620, not 0600"),
        ] {
            fs::set_permissions(&config, fs::Permissions::from_mode(mode)).unwrap();

            let (status, lines) = lab.diagnose().await;

            assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
            assert_eq!(
                line_of_check(&lines, "config"),
                format!(
                    "config\tfail\t{config} has permissions {found}: run `chmod 600 '{config}'`",
                    config = config.display()
                )
            );
        }
        drop(lab);
    }

    fn detail_of_check<'a>(lines: &'a [String], check: &str) -> &'a str {
        line_of_check(lines, check)
            .split(SPEC_FIELD_SEPARATOR)
            .nth(2)
            .unwrap()
    }

    fn verdict_word_of_check<'a>(lines: &'a [String], check: &str) -> &'a str {
        line_of_check(lines, check)
            .split(SPEC_FIELD_SEPARATOR)
            .nth(1)
            .unwrap()
    }

    #[tokio::test]
    async fn spec_3_13_doctor_prints_one_pass_line_per_check_in_order_and_exits_0_on_a_healthy_network()
     {
        let lab = Lab::healthy("healthy").await;

        let (status, lines) = lab.diagnose().await;
        drop(lab);

        assert_eq!(status, ExitStatus::Success);
        let checks: Vec<&str> = lines
            .iter()
            .map(|line| line.split(SPEC_FIELD_SEPARATOR).next().unwrap())
            .collect();
        assert_eq!(checks, ["config", "cards", "sidecars", "relays", "peers"]);
        for check in checks {
            assert_eq!(verdict_word_of_check(&lines, check), "pass", "{lines:?}");
        }
        assert_eq!(detail_of_check(&lines, "cards"), "cards valid: 3");
        assert_eq!(detail_of_check(&lines, "sidecars"), "key files matching: 3");
        assert_eq!(
            detail_of_check(&lines, "relays"),
            "relays answering: 2, reached directly"
        );
        assert_eq!(
            detail_of_check(&lines, "peers"),
            "peers seen by the observer: 1"
        );
    }

    #[tokio::test]
    async fn spec_3_13_doctor_fails_the_cards_check_naming_the_invalid_card_file_and_exits_3() {
        let lab = Lab::healthy("invalid-card").await;
        let invalid_card = lab.directories.card_file(
            &NETWORK_NAME.parse().unwrap(),
            &INVALID_CARD_NAME.parse().unwrap(),
        );
        fs::write(&invalid_card, "handle: [unclosed").unwrap();

        let (status, lines) = lab.diagnose().await;
        drop(lab);

        assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
        assert_eq!(verdict_word_of_check(&lines, "cards"), "fail");
        assert!(
            detail_of_check(&lines, "cards").contains(&format!("{INVALID_CARD_NAME}.yaml")),
            "{lines:?}"
        );
        assert_eq!(detail_of_check(&lines, "sidecars"), "key files matching: 3");
    }

    #[tokio::test]
    async fn spec_3_13_doctor_spells_out_a_control_character_of_a_card_file_name_as_every_line_does()
     {
        let lab = Lab::healthy("control-in-name").await;
        let cards = lab
            .directories
            .cards_directory(&NETWORK_NAME.parse().unwrap());
        fs::write(cards.join("bad\u{1}name.yaml"), "handle: [unclosed").unwrap();

        let (_status, lines) = lab.diagnose().await;
        drop(lab);

        assert!(
            detail_of_check(&lines, "cards").contains("bad\\u{1}name.yaml"),
            "{lines:?}"
        );
    }

    #[tokio::test]
    async fn spec_3_5_doctor_fails_the_cards_check_for_a_card_a_join_would_refuse_naming_both_files()
     {
        let lab = Lab::healthy("unusable-cards").await;
        let public_key = render_public_key(&secret_key(UNRELATED_SEED[0]).public());
        let cards = lab
            .directories
            .cards_directory(&NETWORK_NAME.parse().unwrap());
        fs::write(cards.join("no-key.yaml"), "handle: ada\npublic_key: 00ff\n").unwrap();
        fs::write(
            cards.join("other-network.yaml"),
            format!("handle: ada\npublic_key: {public_key}\nnetwork: acme\n"),
        )
        .unwrap();

        let (status, lines) = lab.diagnose().await;
        drop(lab);

        assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
        assert_eq!(verdict_word_of_check(&lines, "cards"), "fail");
        let detail = detail_of_check(&lines, "cards");
        assert!(detail.contains("no-key.yaml"), "{lines:?}");
        assert!(detail.contains("other-network.yaml"), "{lines:?}");
    }

    #[tokio::test]
    async fn spec_3_13_doctor_fails_the_sidecars_check_when_a_sidecar_belongs_to_another_key_and_exits_3()
     {
        let lab = Lab::healthy("mismatched-sidecar").await;
        let sidecar = lab.directories.card_sidecar_file(
            &NETWORK_NAME.parse().unwrap(),
            &OTHER_CARD_NAME.parse().unwrap(),
        );
        fs::write(
            &sidecar,
            format!("{}\n", data_encoding::HEXLOWER.encode(&UNRELATED_SEED)),
        )
        .unwrap();

        let (status, lines) = lab.diagnose().await;
        drop(lab);

        assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
        assert_eq!(verdict_word_of_check(&lines, "cards"), "pass");
        assert_eq!(verdict_word_of_check(&lines, "sidecars"), "fail");
        assert!(
            detail_of_check(&lines, "sidecars").contains(&format!("{OTHER_CARD_NAME}.key")),
            "{lines:?}"
        );
    }

    #[tokio::test]
    async fn spec_3_13_doctor_says_what_is_wrong_with_a_card_s_key_file_and_how_to_go_on() {
        const OTHERS_MAY_READ: u32 = 0o644;
        type Damage = fn(&Path);
        let lab = Lab::healthy("damaged-key-file").await;
        let network = NETWORK_NAME.parse().unwrap();
        let name = OTHER_CARD_NAME.parse().unwrap();
        let card_file = lab
            .directories
            .card_file(&network, &name)
            .display()
            .to_string();
        let key_file = lab.directories.card_sidecar_file(&network, &name);
        let key_path = key_file.display().to_string();
        let damages: [(Damage, String); 6] = [
            (
                |file| {
                    fs::set_permissions(file, fs::Permissions::from_mode(OTHERS_MAY_READ)).unwrap();
                },
                format!(
                    "the card's key file has permissions 0644; only 0600 is accepted: run `chmod 600 '{key_path}'`"
                ),
            ),
            (
                |file| {
                    fs::set_permissions(file, fs::Permissions::from_mode(OWNER_ONLY_FILE_MODE))
                        .unwrap();
                    fs::write(
                        file,
                        format!("{}\n", data_encoding::HEXLOWER.encode(&UNRELATED_SEED)),
                    )
                    .unwrap();
                },
                format!(
                    "the card's key file holds the key of another card: restore it from your backup, or move `{card_file}` and `{key_path}` to another place and make the card anew with `estafette create-card lab ned`, which the others then see as a new member"
                ),
            ),
            (
                |file| {
                    fs::write(
                        file,
                        format!("{}zz", data_encoding::HEXLOWER.encode(&UNRELATED_SEED)),
                    )
                    .unwrap();
                },
                "the card's key file holds 64 or more hexadecimal characters, but not a key's 64 alone: leave in it the 64 characters of its key and nothing else, with at most one newline after them".to_owned(),
            ),
            (
                |file| fs::write(file, "\n".repeat(SIDECAR_READ_LIMIT_BYTES)).unwrap(),
                "the card's key file is 4096 bytes long or longer, too long to be a key: leave in it the 64 characters of its key and nothing else, with at most one newline after them".to_owned(),
            ),
            (
                |file| fs::write(file, "no key").unwrap(),
                format!(
                    "the card's key file holds no key, which is 64 hexadecimal characters: restore it from your backup, or move `{card_file}` and `{key_path}` to another place and make the card anew with `estafette create-card lab ned`, which the others then see as a new member"
                ),
            ),
            (
                |file| fs::remove_file(file).unwrap(),
                format!(
                    "the card's key file is missing: restore it from your backup, or move `{card_file}` to another place and make the card anew with `estafette create-card lab ned`, which the others then see as a new member"
                ),
            ),
        ];

        for (damage, told) in damages {
            damage(&key_file);

            let (status, lines) = lab.diagnose().await;

            assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
            assert_eq!(
                line_of_check(&lines, "sidecars"),
                format!("sidecars\tfail\t{key_path}: {told}")
            );
        }
        drop(lab);
    }

    #[test]
    fn spec_864_doctor_fails_the_sidecars_check_for_a_sidecar_that_is_a_fifo_and_exits_3() {
        let fifo = crate::test_waits::FifoWithNoWriter::made("doctor");
        let fifo_path = fifo.path();

        let ((status, lines), sidecar) = crate::test_waits::ended_on_a_thread_within_once_begun(
            "end of a doctor run whose sidecar is a FIFO",
            crate::test_waits::FIFO_WORK_ENDS_WITHIN,
            &fifo,
            async move |bound| {
                let lab = Lab::healthy_holding(
                    crate::test_waits::begun_once_held(bound, Lab::slot()).await,
                    "fifo-sidecar",
                )
                .await;
                let sidecar = lab.directories.card_sidecar_file(
                    &NETWORK_NAME.parse().unwrap(),
                    &OTHER_CARD_NAME.parse().unwrap(),
                );
                fs::rename(&sidecar, lab.root.join("sidecar-set-aside")).unwrap();
                std::os::unix::fs::symlink(&fifo_path, &sidecar).unwrap();
                let diagnosed = lab.diagnose().await;
                drop(lab);
                (diagnosed, sidecar)
            },
        );

        assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
        assert_eq!(
            line_of_check(&lines, "sidecars"),
            format!(
                "sidecars\tfail\t{}: the card's key file is not a regular file",
                sidecar.display()
            )
        );
    }

    #[tokio::test]
    async fn spec_3_13_doctor_counts_a_sidecar_held_by_a_running_session_as_matching() {
        let lab = Lab::healthy("held-sidecar").await;
        let sidecar = lab
            .directories
            .card_sidecar_file(&NETWORK_NAME.parse().unwrap(), &CARD_NAME.parse().unwrap());
        let public_key = SecretKey::from_bytes(&CARD_SEED).public();
        let _session = claim(&sidecar, public_key.as_bytes(), &RuntimeClock)
            .await
            .unwrap();
        let (mut effects, probe_relay) = lab.effects();
        let clock = StandingClock::standing_now();
        effects.monotonic = clock.monotonic();
        let (record, mut recorded) = recorded_events();
        effects.report = record;

        let ((status, lines), ()) = tokio::try_join!(
            answered_within(
                DIAGNOSIS_WITHIN,
                "end of the doctor's diagnosis once the test moved every wait it asked",
                lab.diagnose_with(effects, probe_relay),
            ),
            async {
                clock.moved_through_the_claim_pauses().await;
                moved_past_the_observer_wait(&clock, &mut recorded).await;
                Ok::<(), WaitMissed>(())
            }
        )
        .or_fail_the_test();
        drop(lab);

        assert_eq!(status, ExitStatus::Success);
        assert_eq!(detail_of_check(&lines, "sidecars"), "key files matching: 3");
    }

    /// The longest a diagnosis takes once the test has moved every wait it asked: chosen, not measured, far above the real work of binding and probing.
    const DIAGNOSIS_WITHIN: Duration = Duration::from_secs(60);
    /// The deadline the doctor gives each relay's answer as built, which spec:450 leaves to the implementer.
    const BUILT_RELAY_ANSWER_DEADLINE: Duration = Duration::from_secs(5);
    const OBSERVER_WAIT_WAITER: &str = "the doctor's observer wait";

    /// Moves the clock by the observer wait once the doctor's observer has joined the topic and listed its first peer, so the wait ends with the peer counted.
    async fn moved_past_the_observer_wait(
        clock: &StandingClock,
        recorded: &mut UnboundedReceiver<RecordedEvent>,
    ) {
        let mut awaited = vec![TOPIC_JOINED, ENTRY_CREATED];
        while !awaited.is_empty() {
            let (seen, _fields) = next_recorded_among(recorded, &awaited)
                .await
                .or_fail_the_test();
            awaited.retain(|name| *name != seen);
        }
        clock
            .moved_by_the_span_a_waiter_waits(OBSERVER_WAIT_WAITER, SPEC_OBSERVER_WAIT)
            .await;
    }

    #[tokio::test]
    async fn spec_3_13_doctor_fails_the_relays_check_naming_a_relay_that_does_not_answer_and_exits_3()
     {
        let lab = Lab::healthy("silent-relay").await;
        let (mut effects, _) = lab.effects();
        let clock = StandingClock::standing_now();
        effects.monotonic = clock.monotonic();
        let (record, mut recorded) = recorded_events();
        effects.report = record;
        let observer_started = Arc::new(AtomicBool::new(false));
        let observer_start_noted = Arc::clone(&observer_started);
        let bind_endpoint = effects.bind_endpoint;
        effects.bind_endpoint = Box::new(move |key, gate_key, relays, monotonic, placement| {
            observer_start_noted.store(true, Ordering::SeqCst);
            bind_endpoint(key, gate_key, relays, monotonic, placement)
        });
        let silent_check: RelayCheck = Arc::new(|relay, _web_proxy| {
            Box::pin(async move {
                if relay.to_string() == SECOND_RELAY {
                    std::future::pending::<()>().await;
                }
                RelayAnswer::Relay
            })
        });

        let ((status, lines), ()) = tokio::try_join!(
            answered_within(
                DIAGNOSIS_WITHIN,
                "end of the doctor's diagnosis once the test moved every wait it asked",
                lab.diagnose_with(effects, silent_check),
            ),
            async {
                clock
                    .asked_to_wake(
                        &format!(
                            "the doctor's relay answers, due {BUILT_RELAY_ANSWER_DEADLINE:?} past the clock's reading"
                        ),
                        later_by(clock.now(), BUILT_RELAY_ANSWER_DEADLINE),
                    )
                    .await;
                assert!(
                    !observer_started.load(Ordering::SeqCst),
                    "the doctor ended its relays check before the clock it was handed read the relay deadline"
                );
                clock.move_forward(BUILT_RELAY_ANSWER_DEADLINE);
                moved_past_the_observer_wait(&clock, &mut recorded).await;
                Ok::<(), WaitMissed>(())
            }
        )
        .or_fail_the_test();
        drop(lab);

        assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
        assert_eq!(verdict_word_of_check(&lines, "relays"), "fail");
        assert_eq!(
            detail_of_check(&lines, "relays"),
            format!(
                "{SECOND_RELAY} does not answer within {BUILT_RELAY_ANSWER_DEADLINE:?}; tried directly"
            )
        );
        assert!(!detail_of_check(&lines, "relays").contains(LIVE_RELAY));
        assert_eq!(verdict_word_of_check(&lines, "peers"), "pass");
    }

    /// The name a certificate is issued for when the test's relay is to hold one for another name.
    const ANOTHER_NAME: &str = "another.estafette.invalid";
    /// What a web server that serves every path answers any request.
    const WEB_PAGE_ANSWER: &str =
        "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

    /// An HTTPS server on this machine that holds no certificate for any name, and so refuses every handshake by an alert.
    async fn server_holding_no_certificate() -> RelayUrl {
        let server = rustls::ServerConfig::builder_with_provider(default_provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(ResolvesServerCertUsingSni::new()));
        let listener = TcpListener::bind((LOOPBACK_NAME, 0)).await.unwrap();
        let url = https_url_at(listener.local_addr().unwrap());
        let acceptor = TlsAcceptor::from(Arc::new(server));
        tokio::spawn(async move {
            while let Ok((stream, _from)) = listener.accept().await {
                acceptor.accept(stream).await.unwrap_err();
            }
        });
        url
    }

    #[tokio::test]
    async fn host_behind_a_proxy_decision_9_doctor_says_a_server_that_refuses_the_handshake_likely_holds_no_certificate()
     {
        let relay = server_holding_no_certificate().await;

        let (status, verdict, detail) =
            relays_line_for("no-certificate-held", &relay, &CaTlsConfig::embedded()).await;

        assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
        assert_eq!(verdict, "fail");
        assert!(
            detail.starts_with(&format!(
                "{relay} refuses the TLS handshake, so it likely holds no certificate for its name: received fatal alert: "
            )),
            "{detail}"
        );
    }

    /// The relays line of a diagnosis of a network naming the one relay, the relay checked for real while trusting the authorities.
    async fn relays_line_for(
        test_name: &str,
        relay: &RelayUrl,
        authorities: &CaTlsConfig,
    ) -> (ExitStatus, String, String) {
        let lab = Lab::without_peers(test_name).await;
        lab.name_the_relay_alone(relay);
        let (effects, _) = lab.effects();
        let check =
            relay_check_as_a_member(authorities, DnsResolver::new, || secret_key(OBSERVER_SEED))
                .unwrap();

        let (status, lines) = answered_within(
            DIAGNOSIS_WITHIN,
            "end of the doctor's diagnosis with the relay checked for real",
            lab.diagnose_with(effects, check),
        )
        .await
        .or_fail_the_test();
        drop(lab);

        (
            status,
            verdict_word_of_check(&lines, "relays").to_owned(),
            detail_of_check(&lines, "relays").to_owned(),
        )
    }

    #[tokio::test]
    async fn host_behind_a_proxy_decision_9_doctor_says_a_port_with_nothing_listening_does_not_answer()
     {
        let held = TcpSocket::new_v4().unwrap();
        held.bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .unwrap();
        let relay = https_url_at(held.local_addr().unwrap());

        let (status, verdict, detail) =
            relays_line_for("closed-relay-port", &relay, &CaTlsConfig::embedded()).await;

        assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
        assert_eq!(verdict, "fail");
        assert!(
            detail.starts_with(&format!("{relay} does not answer: ")),
            "{detail}"
        );
        drop(held);
    }

    #[tokio::test]
    async fn host_behind_a_proxy_decision_9_doctor_says_a_certificate_for_another_name_is_not_valid_for_the_relays_name()
     {
        let (relay, certificate) = web_server_certified_for(ANOTHER_NAME, WEB_PAGE_ANSWER).await;

        let (status, verdict, detail) = relays_line_for(
            "certificate-for-another-name",
            &relay,
            &CaTlsConfig::custom_roots([certificate]),
        )
        .await;

        assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
        assert_eq!(verdict, "fail");
        assert!(
            detail.starts_with(&format!(
                "{relay} presents a certificate that is not valid for its name: "
            )),
            "{detail}"
        );
    }

    #[tokio::test]
    async fn host_behind_a_proxy_decision_9_doctor_says_a_web_server_with_a_valid_certificate_is_no_relay()
     {
        let (relay, certificate) = web_server_certified_for(LOOPBACK_NAME, WEB_PAGE_ANSWER).await;

        let (status, verdict, detail) = relays_line_for(
            "web-server-for-a-relay",
            &relay,
            &CaTlsConfig::custom_roots([certificate]),
        )
        .await;

        assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
        assert_eq!(verdict, "fail");
        assert!(
            detail.starts_with(&format!("{relay} answers, but not as a relay: ")),
            "{detail}"
        );
    }

    #[tokio::test]
    async fn host_behind_a_proxy_decision_9_doctor_says_that_a_certificate_comes_from_an_authority_not_trusted()
     {
        let (relay, _certificate) = web_server_certified_for(LOOPBACK_NAME, WEB_PAGE_ANSWER).await;

        let (status, verdict, detail) =
            relays_line_for("untrusted-certificate", &relay, &CaTlsConfig::embedded()).await;

        assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
        assert_eq!(verdict, "fail");
        assert!(
            detail.starts_with(&format!(
                "{relay} presents a certificate signed by an authority that estafette does not trust; a web proxy that opens TLS signs with an authority of its own, which estafette trusts once SSL_CERT_FILE names a PEM file that holds it: "
            )),
            "{detail}"
        );
    }

    #[cfg(feature = "relay")]
    #[tokio::test]
    async fn host_behind_a_proxy_decision_9_doctor_passes_a_relay_that_answers_over_https_with_a_certificate_for_its_name()
     {
        let (server, certificate) = https_relay(AllowAll).await;
        let relay = https_url_at(server.https_addr().unwrap());

        let (_status, verdict, detail) = relays_line_for(
            "https-relay",
            &relay,
            &CaTlsConfig::custom_roots([certificate]),
        )
        .await;

        assert_eq!(
            (verdict.as_str(), detail.as_str()),
            ("pass", "relays answering: 1, reached directly")
        );
    }

    #[tokio::test]
    async fn spec_3_13_doctor_fails_the_peers_check_when_the_observer_sees_no_peer_and_exits_3() {
        let lab = Lab::without_peers("no-peer").await;

        let (status, lines) = lab.diagnose().await;
        drop(lab);

        assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
        assert_eq!(verdict_word_of_check(&lines, "peers"), "fail");
        assert_eq!(
            detail_of_check(&lines, "peers"),
            "nobody else was seen in the network: this passes once an agent has joined and can be reached"
        );
        assert_eq!(verdict_word_of_check(&lines, "config"), "pass");
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_13_doctor_passes_the_relays_check_of_a_network_that_names_no_host_saying_how_to_meet_others()
     {
        let lab = Lab::without_peers("no-host").await;
        lab.name_no_host();

        let (status, lines) = answered_within(
            DIAGNOSIS_WITHIN,
            "end of the doctor's diagnosis of a network with no host",
            lab.diagnose(),
        )
        .await
        .or_fail_the_test();
        drop(lab);

        assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
        assert_eq!(verdict_word_of_check(&lines, "relays"), "pass");
        assert_eq!(
            detail_of_check(&lines, "relays"),
            "the network names no host, so its sessions meet only here. To meet sessions elsewhere, join their network by its invitation (`ESTAFETTE_INVITATION`, or `estafette network join '<invitation>'`), or give this one a host"
        );
    }

    #[tokio::test]
    async fn spec_3_13_doctor_fails_the_config_check_for_a_network_without_a_configuration_file() {
        let lab = Lab::without_peers("no-config").await;
        fs::remove_file(lab.config_path()).unwrap();

        let (status, lines) = lab.diagnose().await;
        drop(lab);

        assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
        for check in ["config", "relays", "peers"] {
            assert_eq!(
                line_of_check(&lines, check),
                format!(
                    "{check}\tfail\tthere is no network lab here: `estafette network create lab` makes it, `estafette network join '<invitation>'` joins one"
                )
            );
        }
    }

    #[tokio::test]
    async fn spec_3_13_doctor_fails_the_peers_check_with_the_topic_failure_and_exits_3_when_the_observers_topic_lagged()
     {
        let LaggedObservation {
            observation,
            router,
            keepers,
        } = lagged_observation("lagged-doctor").await;
        let mut output = Vec::new();

        let status = outcome_after_the_topic_failure(
            &router,
            "doctor",
            finish_with_visible_peer_check(
                Report::new(&mut output),
                Ok(observation),
                NOBODY_ELSE_SEEN.to_owned(),
            ),
        )
        .await
        .unwrap();
        drop(keepers);

        assert_eq!(status, ExitStatus::DoctorFoundFailedCheck);
        assert_eq!(
            String::from_utf8(output).unwrap(),
            format!(
                "{PEERS_CHECK_NAME}{SPEC_FIELD_SEPARATOR}{FAILED_VERDICT_WORD}{SPEC_FIELD_SEPARATOR}{LAGGED_TOPIC_MESSAGE}\n"
            )
        );
    }
}
