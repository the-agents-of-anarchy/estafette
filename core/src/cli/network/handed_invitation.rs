//! The network a command serves by the invitation its environment hands it: read without a word of its content, joined on this disk where it can be, and held in memory where it cannot.

use std::ffi::OsString;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use super::{
    Failure, NetworkCommandError, NetworkFilesystem, NetworkToServe, NetworkToServeError,
    OR_AN_INVITATION_OF_THIS_VERSION, configuration_of_invitation, giving_a_network_up,
    invited_network, prepare_host_command, write_new_network_file,
};
use crate::cli::handed::{
    INVITATION_VARIABLE, handed_text, invitation_from_a_file, show_invitation_command,
};
use crate::cli::infra::NETWORK_PLACEHOLDER;
use crate::cli::lines::add_host_command;
use crate::config::{
    COMMAND_LOCK_WAIT, ConfigError, HELD_BY_ANOTHER, HostAtTwoRelays, InvitedHostsNotMoved,
    NetworkConfig, StandingHosts,
};
use crate::dirs::{Directories, is_out_of_reach};
use crate::event::{Event, ExitStatus, HeldInMemory, ProcessEvent};
use crate::handle::Handle;
use crate::invite::{
    INVITATION_PREFIX, InviteError, USE_THE_VERSION_THAT_PRINTED_IT, parse_invitation,
};
use crate::network_told::NetworkTold;
use crate::program::{Program, ToldByAProgram};
use estafette_private_entry::is_unsafe_directory;
use estafette_trace::{Variable, network_named_by_the_variable};

/// What to do about a text that is no whole invitation.
fn put_the_whole_line(program: Program) -> String {
    format!(
        "put the whole line there that {} prints where the network was made",
        show_invitation_command(program, NETWORK_PLACEHOLDER)
    )
}

/// What to hand over where the invitation gives a network nobody can join.
fn hand_over_another(program: Program) -> String {
    format!(
        "hand over an invitation that {} prints where the network was made",
        show_invitation_command(program, NETWORK_PLACEHOLDER)
    )
}

/// The invitation handed to a process in its environment, whose text nothing prints.
pub struct HandedInvitation {
    text: String,
    /// Whether the variable for the network's name names one beside it, an empty one naming none; what it names the keeper judges.
    stands_beside_a_name: bool,
}

impl HandedInvitation {
    /// The text the environment hands over, none where the variable is unset or holds blanks alone.
    pub fn in_environment(environment: impl Fn(Variable) -> Option<OsString>) -> Option<Self> {
        let stands_beside_a_name = network_named_by_the_variable(&environment).is_some();
        handed_text(environment, INVITATION_VARIABLE).map(|text| Self {
            text,
            stands_beside_a_name,
        })
    }

    /// The network that the text invites to as a keeper is to be told of it: by its name where the environment names none beside it.
    pub(in crate::cli) fn told_to_a_keeper(&self, invited: InvitedNetwork) -> NetworkTold {
        NetworkTold {
            name: (!self.stands_beside_a_name).then_some(invited.network),
            config: invited.config,
        }
    }

    /// The network the text invites to, refusing a text that nobody can join by and an invitation to another network than the one named, in words that tell where the name is given.
    pub(in crate::cli) fn network(
        &self,
        named: Option<&Handle>,
        name_given: NameGiven,
    ) -> Result<InvitedNetwork, InvitationRefused> {
        let invitation = parse_invitation(&self.text).map_err(InvitationRefused::from)?;
        let network = invited_network(&invitation).map_err(unusable)?;
        if let Some(named) = named.filter(|named| **named != network) {
            return Err(InvitationRefused::OfAnotherName {
                named: named.clone(),
                invited: network,
                name_given,
            });
        }
        let config = configuration_of_invitation(&invitation).map_err(unusable)?;
        config
            .validate(Path::new(INVITATION_VARIABLE.name()))
            .map_err(InvitationRefused::UnusableConfiguration)?;
        Ok(InvitedNetwork {
            network,
            config,
            name_given,
        })
    }
}

/// Where a person gives the name of the network beside the invitation.
#[derive(Debug, Clone, Copy)]
pub enum NameGiven {
    AfterTheCommand,
    InTheVariable,
}

impl NameGiven {
    /// What a person does to give this name.
    fn giving(self, network: &Handle) -> String {
        let name = network.as_str();
        match self {
            Self::AfterTheCommand => format!("give the command the name {name}"),
            Self::InTheVariable => format!("set {} to {name}", Variable::Network),
        }
    }
}

/// The refusal of an invitation that was read and that `network join` refuses.
fn unusable(refusal: Failure) -> InvitationRefused {
    InvitationRefused::Unusable(Box::new(NetworkCommandError(refusal)))
}

/// The network an invitation names and the configuration it gives.
pub(in crate::cli) struct InvitedNetwork {
    pub(in crate::cli) network: Handle,
    pub(in crate::cli) config: NetworkConfig,
    name_given: NameGiven,
}

impl InvitedNetwork {
    /// Refuses the configuration that stands here under the network's name when its secret or owner is another.
    pub(in crate::cli) fn require_same_network(
        &self,
        standing: &NetworkConfig,
        directories: &Directories,
    ) -> Result<(), InvitationRefused> {
        if standing.is_of_the_same_network_as(&self.config) {
            return Ok(());
        }
        Err(InvitationRefused::AnotherNetworkStands {
            network: self.network.clone(),
            config_file: directories.network_config_file(&self.network),
            name_given: self.name_given,
        })
    }
}

/// Why the invitation handed over is not taken.
#[derive(Debug)]
pub enum InvitationRefused {
    /// The text is no invitation to join by.
    Unreadable(InvitationUnreadable),
    /// The invitation gives a network nobody can join, as `network join` says of it.
    Unusable(Box<NetworkCommandError>),
    /// The invitation gives a configuration that is no network's.
    UnusableConfiguration(ConfigError),
    /// Another network is named than the invitation's.
    OfAnotherName {
        named: Handle,
        invited: Handle,
        name_given: NameGiven,
    },
    /// Another network of the invitation's name stands here.
    AnotherNetworkStands {
        network: Handle,
        config_file: PathBuf,
        name_given: NameGiven,
    },
}

impl InvitationRefused {
    /// How a process ends that this stops: as a usage error when the invitation or the name beside it is at fault.
    pub(in crate::cli) const fn exit_status(&self) -> ExitStatus {
        match self {
            Self::Unreadable(_)
            | Self::Unusable(_)
            | Self::UnusableConfiguration(_)
            | Self::OfAnotherName { .. } => ExitStatus::UsageError,
            Self::AnotherNetworkStands { .. } => ExitStatus::Failure,
        }
    }
}

impl From<InviteError> for InvitationRefused {
    fn from(refusal: InviteError) -> Self {
        Self::Unreadable(refusal.into())
    }
}

impl ToldByAProgram for InvitationRefused {
    fn tell(&self, program: Program, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable(refusal) => write!(
                formatter,
                "{}{}",
                refusal.told_by(program),
                invitation_from_a_file()
            ),
            Self::Unusable(refusal) => write!(
                formatter,
                "{INVITATION_VARIABLE}: {}; {}{}",
                refusal.told_by(program),
                hand_over_another(program),
                invitation_from_a_file()
            ),
            Self::UnusableConfiguration(refusal) => write!(
                formatter,
                "{}; {}{}",
                refusal.told_by(program),
                hand_over_another(program),
                invitation_from_a_file()
            ),
            Self::OfAnotherName {
                named,
                invited,
                name_given,
            } => write!(
                formatter,
                "the invitation in {INVITATION_VARIABLE} is of another network than {named}: {}, or put into {INVITATION_VARIABLE} the one that {} prints, or unset {INVITATION_VARIABLE}{from_a_file}",
                name_given.giving(invited),
                show_invitation_command(program, named.as_str()),
                named = named.as_str(),
                from_a_file = invitation_from_a_file()
            ),
            Self::AnotherNetworkStands {
                network,
                config_file,
                name_given,
            } => write!(
                formatter,
                "network {network} already stands here with another secret or owner than the invitation in {INVITATION_VARIABLE}, so nothing was written. To use it as it is, unset {INVITATION_VARIABLE} and {}. To put the invited one in its place, {}",
                name_given.giving(network),
                giving_a_network_up(network, config_file.parent().unwrap_or(config_file)),
                network = network.as_str()
            ),
        }
    }
}

/// Why the text handed over is no invitation to join by, in words that hold nothing of the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvitationUnreadable {
    /// It does not start as an invitation does.
    WrongPrefix,
    /// What follows the prefix is not one whole invitation.
    CutOrDamaged,
    /// Another version of estafette printed it.
    OfAnotherVersion,
    /// It names no host.
    NoHost,
}

impl From<InviteError> for InvitationUnreadable {
    fn from(refusal: InviteError) -> Self {
        match refusal {
            InviteError::WrongPrefix { .. } => Self::WrongPrefix,
            InviteError::NoHost => Self::NoHost,
            InviteError::OfAnotherVersion => Self::OfAnotherVersion,
            InviteError::CutOrDamaged | InviteError::Encode(_) => Self::CutOrDamaged,
        }
    }
}

impl ToldByAProgram for InvitationUnreadable {
    fn tell(&self, program: Program, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WrongPrefix => write!(
                formatter,
                "{INVITATION_VARIABLE} holds no invitation: the text must start with `{INVITATION_PREFIX}`; {}",
                put_the_whole_line(program)
            ),
            Self::CutOrDamaged => write!(
                formatter,
                "{INVITATION_VARIABLE} holds no invitation: the text is cut short or damaged; {}",
                put_the_whole_line(program)
            ),
            Self::OfAnotherVersion => write!(
                formatter,
                "{INVITATION_VARIABLE} holds an invitation of another version of estafette: {USE_THE_VERSION_THAT_PRINTED_IT}, {OR_AN_INVITATION_OF_THIS_VERSION}"
            ),
            Self::NoHost => write!(
                formatter,
                "the invitation in {INVITATION_VARIABLE} names no host, and sessions that share no machine meet through a host alone: where the network was made, make one with {}, and hand over the invitation it has then",
                prepare_host_command(program, NETWORK_PLACEHOLDER)
            ),
        }
    }
}

/// Joins the network of the invitation handed over, refusing a name that is not the invitation's, and holds it in memory where the network's file cannot be written or another program holds it, which is recorded.
pub(super) fn network_of_invitation(
    handed: &HandedInvitation,
    named: Option<&Handle>,
    directories: &Directories,
    filesystem: &impl NetworkFilesystem,
    record: &dyn Fn(Event),
) -> Result<NetworkToServe, NetworkToServeError> {
    let invited = handed.network(named, NameGiven::AfterTheCommand)?;
    let joined = joined_configuration(&invited, directories, filesystem)?;
    let network = invited.network;
    if !joined.hosts_not_moved.is_empty() {
        record(
            ProcessEvent::InvitedHostsNotMoved(InvitedHostsNotMoved {
                variable: INVITATION_VARIABLE,
                moving_command: add_host_command(Program::Estafette, &network),
                network: network.clone(),
                standing: StandingHosts::InTheFileHere,
                hosts: joined.hosts_not_moved,
            })
            .into(),
        );
    }
    if joined.gave_the_file_its_first_host {
        record(
            ProcessEvent::FirstHostInvited {
                network: network.clone(),
            }
            .into(),
        );
    }
    match joined.unkept {
        None => Ok(NetworkToServe::configured_here(network)),
        Some(Unkept {
            held,
            config,
            failure: Failure::Io { path, source },
        }) if !is_unsafe_directory(&source) => {
            record(
                ProcessEvent::NetworkServedFromMemory {
                    network: network.clone(),
                    held,
                    path,
                    source,
                }
                .into(),
            );
            Ok(NetworkToServe::held_in_memory(network, held, config))
        }
        Some(unkept) => Err(unkept.failure.into()),
    }
}

/// What came of joining: the hosts that the network's file and the invitation name at different relays, whether a file that stood without a host now names one, and what the file lacks, none where it holds all.
struct Joined {
    hosts_not_moved: Vec<HostAtTwoRelays>,
    gave_the_file_its_first_host: bool,
    unkept: Option<Unkept>,
}

/// What the network's file lacks since it could not be written, with the configuration it would hold.
struct Unkept {
    held: HeldInMemory,
    config: NetworkConfig,
    failure: Failure,
}

/// Writes the network's file where none stands, else adds the invited hosts to the one that stands, which another session may have written in the same moment.
fn joined_configuration(
    invited: &InvitedNetwork,
    directories: &Directories,
    filesystem: &impl NetworkFilesystem,
) -> Result<Joined, NetworkToServeError> {
    let config_file = directories.network_config_file(&invited.network);
    if let Some(standing) = standing_configuration(&config_file, filesystem)? {
        return with_invited_hosts(&standing, invited, directories, filesystem);
    }
    match write_new_network_file(&invited.network, &invited.config, &config_file, filesystem) {
        Err(Failure::NetworkAlreadyExists {
            left_behind: None, ..
        }) => {
            let standing =
                super::read_network_config(filesystem, &config_file).map_err(Failure::from)?;
            with_invited_hosts(&standing, invited, directories, filesystem)
        }
        written => Ok(Joined {
            hosts_not_moved: Vec::new(),
            gave_the_file_its_first_host: false,
            unkept: written.err().map(|failure| Unkept {
                held: HeldInMemory::Network,
                config: invited.config.clone(),
                failure,
            }),
        }),
    }
}

/// The configuration the network's file holds, none where no file stands or the user may not enter its directory.
pub(super) fn standing_configuration(
    config_file: &Path,
    filesystem: &impl NetworkFilesystem,
) -> Result<Option<NetworkConfig>, Failure> {
    match super::read_network_config(filesystem, config_file) {
        Ok(standing) => Ok(Some(standing)),
        Err(ConfigError::Read { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
            Ok(None)
        }
        Err(ConfigError::Read { .. }) if is_out_of_reach(config_file, filesystem) => Ok(None),
        Err(refusal) => Err(refusal.into()),
    }
}

/// Adds the invited hosts that the standing configuration lacks to its file, leaving a file that lacks none as it stands, and refuses a file of another secret or owner.
fn with_invited_hosts(
    standing: &NetworkConfig,
    invited: &InvitedNetwork,
    directories: &Directories,
    filesystem: &impl NetworkFilesystem,
) -> Result<Joined, NetworkToServeError> {
    invited.require_same_network(standing, directories)?;
    let (grown, hosts_not_moved) = standing.with_hosts_added_from(&invited.config);
    let unkept = grown.and_then(|config| {
        let refusal = invited
            .config
            .identity()
            .replace_standing_file(
                filesystem,
                &directories.network_config_file(&invited.network),
                COMMAND_LOCK_WAIT,
                |standing| {
                    let (grown, _) = standing.with_hosts_added_from(&invited.config);
                    grown.map(|grown| grown.hosts)
                },
            )
            .err()?;
        let (held, failure) = match refusal {
            ConfigError::Write { path, source } => {
                (HeldInMemory::AddedHosts, Failure::Io { path, source })
            }
            ConfigError::FileHeld { path } => (
                HeldInMemory::AddedHostsOfAHeldFile,
                Failure::Io {
                    path,
                    source: io::Error::new(io::ErrorKind::WouldBlock, HELD_BY_ANOTHER),
                },
            ),
            refusal @ (ConfigError::Read { .. }
            | ConfigError::OutOfReach { .. }
            | ConfigError::Malformed { .. }
            | ConfigError::Unserializable(_)
            | ConfigError::FileGone { .. }
            | ConfigError::FileOfAnotherNetwork { .. }
            | ConfigError::InvalidField { .. }
            | ConfigError::InvalidHost { .. }) => {
                (HeldInMemory::AddedHosts, Failure::Config(refusal))
            }
        };
        Some(Unkept {
            held,
            config,
            failure,
        })
    });
    Ok(Joined {
        hosts_not_moved,
        gave_the_file_its_first_host: standing.hosts.is_empty() && unkept.is_none(),
        unkept,
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Mutex;

    use super::super::{NetworkAsked, ServingCommand, network_to_serve};
    use super::*;
    use crate::cli::cards::CardRegistryReader;
    use crate::clock::{BlockingClock, ThreadClock};
    use crate::config::{OwnNetworkText, StandingNetworkFiles};
    use crate::crypto::{KEY_LEN, NetworkSecret};
    use crate::dirs::scratch::{scratch_directory, scratch_environment};
    use crate::dirs::{
        CardsDirectoryOverride, DirectoryFilesystem, FileTextReader, OperatingSystemFilesystem,
    };
    use crate::invite::render_invitation;
    use crate::keys::render_network_secret;
    use crate::secret_leak_forms::{SECRET_DEBUG_CASES, text_forms_of};
    use crate::seeded_draws::Draws;
    use crate::session_start::{NetworkKeeping, SessionNetwork};
    use crate::wire::{HostAddr, Invitation, Version, WirePublicKey, WireRelayUrl};

    /// The operating system's number for a write on a file system mounted read-only.
    const READ_ONLY_FILE_SYSTEM: i32 = 30;
    const USER: u32 = 1000;
    const INVITED: &str = "handed";
    const RELAY: &str = "https://relay-one.example/";

    /// An empty file system mounted read-only, whose directories stand.
    struct MountedReadOnly;

    impl MountedReadOnly {
        fn refused<Written>() -> io::Result<Written> {
            Err(io::Error::from_raw_os_error(READ_ONLY_FILE_SYSTEM))
        }
    }

    impl DirectoryFilesystem for MountedReadOnly {
        fn create_private_directory(&self, _path: &Path) -> io::Result<()> {
            Ok(())
        }

        fn user_id(&self) -> u32 {
            USER
        }

        fn whole_path(&self, path: &Path) -> io::Result<PathBuf> {
            Ok(path.to_path_buf())
        }
    }

    impl FileTextReader for MountedReadOnly {
        fn read_text(&self, _path: &Path) -> io::Result<String> {
            Err(io::ErrorKind::NotFound.into())
        }

        fn path_exists(&self, _path: &Path) -> io::Result<bool> {
            Ok(false)
        }
    }

    impl CardRegistryReader for MountedReadOnly {
        fn read_directory(&self, _path: &Path) -> io::Result<Vec<PathBuf>> {
            Err(io::ErrorKind::NotFound.into())
        }
    }

    impl StandingNetworkFiles for MountedReadOnly {
        type Lock = ();

        fn lock_clock(&self) -> &dyn BlockingClock {
            &ThreadClock
        }

        fn try_lock_network_file(&self, _config_file: &Path) -> io::Result<Option<()>> {
            Self::refused().map(Some)
        }

        fn replace_file(
            &self,
            _path: &Path,
            _replacement: &OwnNetworkText,
            _locked: &(),
        ) -> io::Result<bool> {
            Self::refused()
        }
    }

    impl NetworkFilesystem for MountedReadOnly {
        fn create_new_owner_only_file(&self, _path: &Path, _contents: &str) -> io::Result<()> {
            Self::refused()
        }

        fn remove_file(&self, _path: &Path) -> io::Result<()> {
            Self::refused()
        }
    }

    fn directories() -> Directories {
        directories_in(Path::new("/scratch"), &MountedReadOnly)
    }

    fn directories_in(root: &Path, filesystem: &impl DirectoryFilesystem) -> Directories {
        Directories::establish(
            scratch_environment(root),
            filesystem,
            CardsDirectoryOverride::NotOffered,
        )
        .unwrap()
    }

    fn invitation_with(secret: [u8; KEY_LEN]) -> Invitation {
        let key =
            |seed| WirePublicKey::from(iroh::SecretKey::from_bytes(&[seed; KEY_LEN]).public());
        Invitation {
            v: Version::CURRENT,
            network: INVITED.to_owned(),
            secret: NetworkSecret::from_bytes(secret),
            owner: key(1),
            hosts: vec![HostAddr {
                v: Version::CURRENT,
                id: key(2),
                relay: WireRelayUrl::try_from(RELAY.to_owned()).unwrap(),
            }],
        }
    }

    fn drawn_secret(case: u64) -> [u8; KEY_LEN] {
        let mut draws = Draws::seeded(case);
        std::array::from_fn(|_| draws.byte())
    }

    /// Settles the network of a session handed the text, on a disk mounted read-only, with every line it told.
    fn settled_read_only(
        text: &str,
        named: Option<&str>,
    ) -> (Result<NetworkToServe, NetworkToServeError>, Vec<String>) {
        settled_on(&directories(), &MountedReadOnly, Some(text), named)
    }

    /// Settles the network of a session handed the text, where there is one, on the disk, with every line it told.
    fn settled_on(
        directories: &Directories,
        filesystem: &(impl NetworkFilesystem + CardRegistryReader),
        text: Option<&str>,
        named: Option<&str>,
    ) -> (Result<NetworkToServe, NetworkToServeError>, Vec<String>) {
        let told = Mutex::new(Vec::new());
        let record: &dyn Fn(Event) = &|event| {
            told.lock().unwrap().extend(event.run_record_line());
        };
        let settled = network_to_serve(
            NetworkAsked {
                command: ServingCommand::Mcp,
                named: named.map(|name| name.parse().unwrap()),
                handed: HandedInvitation::in_environment(|variable| {
                    text.filter(|_| variable == INVITATION_VARIABLE)
                        .map(Into::into)
                }),
            },
            directories,
            filesystem,
            record,
        )
        .and_then(|settled| {
            settled.made_where_new(directories, filesystem, |bytes| bytes.fill(9), record)
        });
        (settled, told.into_inner().unwrap())
    }

    #[test]
    fn session_from_what_it_is_handed_decision_3_a_disk_mounted_read_only_leaves_the_network_in_memory_and_one_line()
     {
        let secret = drawn_secret(0);
        let text = render_invitation(&invitation_with(secret)).unwrap();

        let (settled, told) = settled_read_only(&text, None);

        let settled = settled.unwrap();
        let SessionNetwork { config, keeping } = settled
            .session_network(&directories(), &MountedReadOnly)
            .unwrap();
        assert_eq!(settled.network().as_str(), INVITED);
        assert!(
            matches!(keeping, NetworkKeeping::InThisProcessAlone),
            "{keeping:?}"
        );
        assert!(
            config.secret == render_network_secret(&NetworkSecret::from_bytes(secret)),
            "the network in memory has another secret"
        );
        assert_eq!(
            config
                .hosts
                .iter()
                .map(|host| host.relay.as_str())
                .collect::<Vec<_>>(),
            [RELAY]
        );
        assert_eq!(
            told,
            [
                "network handed is held in memory alone, since its file cannot be written: /scratch/c/estafette/networks/handed.toml: Read-only file system (os error 30); each start reads the invitation again, and a disk that can be written there keeps the network. Every host learned from now on is held in memory too."
            ]
        );
    }

    #[test]
    fn session_from_what_it_is_handed_decision_2_a_disk_that_can_be_written_keeps_the_network_in_its_file_for_the_session_handed_it_and_for_one_that_names_it()
     {
        let root = scratch_directory("handed-invitation", "kept-in-its-file");
        let filesystem = OperatingSystemFilesystem::of_this_process().unwrap();
        let directories = directories_in(&root, &filesystem);
        let secret = drawn_secret(0);
        let text = render_invitation(&invitation_with(secret)).unwrap();

        for (handed, named) in [(Some(text.as_str()), None), (None, Some(INVITED))] {
            let settled = settled_on(&directories, &filesystem, handed, named)
                .0
                .unwrap();

            let SessionNetwork { config, keeping } =
                settled.session_network(&directories, &filesystem).unwrap();
            let file = root.join("c/estafette/networks/handed.toml");
            assert!(
                matches!(&keeping, NetworkKeeping::InFile(kept) if *kept == file),
                "{keeping:?}"
            );
            assert!(
                config.secret == render_network_secret(&NetworkSecret::from_bytes(secret)),
                "the network in the file has another secret"
            );
        }
    }

    #[test]
    fn session_from_what_it_is_handed_decision_6_the_debug_text_of_a_network_served_or_refused_never_carries_the_secret()
     {
        for case in 0..SECRET_DEBUG_CASES {
            let secret = drawn_secret(case);
            let line = render_invitation(&invitation_with(secret)).unwrap();

            for named in [None, Some("garden")] {
                let (settled, told) = settled_read_only(&line, named);

                let debug_text = format!("{settled:?} {told:?}");
                for form in text_forms_of(&secret) {
                    assert!(!debug_text.contains(&form), "case {case}");
                }
            }
        }
    }

    #[test]
    fn session_from_what_it_is_handed_decision_6_a_text_that_cannot_be_read_is_refused_in_the_same_words_whatever_secret_it_holds()
     {
        let refusals_of = |case| {
            let secret = drawn_secret(case);
            let line = render_invitation(&invitation_with(secret)).unwrap();
            let [uppercase, _, lowercase, ..] = text_forms_of(&secret);
            [
                line.get(..line.len() - 2).unwrap().to_owned(),
                line.get(..line.len() - 1).unwrap().to_owned(),
                format!("{INVITATION_PREFIX}{lowercase}"),
                format!("{INVITATION_PREFIX}{uppercase}"),
                lowercase,
            ]
            .map(|text| {
                let refusal = settled_read_only(&text, None).0.unwrap_err();
                format!("{} {refusal:?}", refusal.told_by(Program::Estafette))
            })
        };
        let of_the_first_secret = refusals_of(0);

        for case in 1..SECRET_DEBUG_CASES {
            assert_eq!(refusals_of(case), of_the_first_secret, "case {case}");
        }
    }
}
