//! The network a command serves by the invitation its environment hands it: read without a word of its content, joined on this disk where it can be, and held in memory where it cannot.

use std::ffi::OsString;
use std::fmt;
use std::path::Path;

use super::{
    Failure, NetworkCommandError, NetworkFilesystem, NetworkToServe, NetworkToServeError,
    invited_configuration, invited_network, io_failure, write_new_network_file,
};
use crate::config::{ConfigError, NetworkConfig};
use crate::dirs::{Directories, INVITATION_VARIABLE, handed_invitation_text, is_unsafe_directory};
use crate::event::{Event, ProcessEvent};
use crate::handle::Handle;
use crate::invite::{INVITATION_PREFIX, InviteError, parse_invitation};
use crate::wire::Invitation;

/// What to do about a text that is no whole invitation.
const PUT_THE_WHOLE_LINE: &str = "put the whole line there that `estafette network show-invitation <network>` prints where the network was made";

/// The text of the invitation handed to a process in its environment, which nothing prints.
pub struct HandedInvitation(String);

impl HandedInvitation {
    /// The text the environment hands over, none where the variable is unset or holds blanks alone.
    pub fn in_environment(environment: impl Fn(&str) -> Option<OsString>) -> Option<Self> {
        handed_invitation_text(&environment).map(Self)
    }

    /// The invitation the text renders.
    fn read(&self) -> Result<Invitation, InvitationUnreadable> {
        parse_invitation(&self.0).map_err(InvitationUnreadable::from)
    }
}

/// Why the text handed over is no invitation to join by, in words that hold nothing of the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvitationUnreadable {
    /// It does not start as an invitation does.
    WrongPrefix,
    /// What follows the prefix is not lowercase hexadecimal.
    NotHexadecimal,
    /// What follows the prefix is not one whole invitation of this version.
    NotWhole,
    /// It names no host.
    NoHost,
}

impl From<InviteError> for InvitationUnreadable {
    fn from(refusal: InviteError) -> Self {
        match refusal {
            InviteError::WrongPrefix { .. } => Self::WrongPrefix,
            InviteError::NotHexadecimal => Self::NotHexadecimal,
            InviteError::NoHost => Self::NoHost,
            InviteError::Codec(_) | InviteError::Encode(_) => Self::NotWhole,
        }
    }
}

impl fmt::Display for InvitationUnreadable {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WrongPrefix => write!(
                formatter,
                "{INVITATION_VARIABLE} holds no invitation: its text must start with `{INVITATION_PREFIX}`; {PUT_THE_WHOLE_LINE}"
            ),
            Self::NotHexadecimal => write!(
                formatter,
                "{INVITATION_VARIABLE} holds no invitation: after the prefix come lowercase hexadecimal digits only, in pairs; {PUT_THE_WHOLE_LINE}"
            ),
            Self::NotWhole => write!(
                formatter,
                "{INVITATION_VARIABLE} holds an invitation that is cut short, damaged or of another version of estafette; {PUT_THE_WHOLE_LINE}"
            ),
            Self::NoHost => write!(
                formatter,
                "the invitation in {INVITATION_VARIABLE} names no host, and sessions that share no machine meet through a host alone: where the network was made, give it one with `estafette network prepare-host`, and hand over the invitation it has then"
            ),
        }
    }
}

/// Joins the network of the invitation handed over, refusing a name that is not the invitation's, and holds it in memory where the disk cannot be written, which is recorded.
pub(super) fn network_of_invitation(
    handed: &HandedInvitation,
    named: Option<Handle>,
    directories: &Directories,
    filesystem: &impl NetworkFilesystem,
    record: &dyn Fn(Event),
) -> Result<NetworkToServe, NetworkToServeError> {
    let invitation = handed
        .read()
        .map_err(NetworkToServeError::InvitationUnreadable)?;
    let network = invited_network(&invitation).map_err(unusable)?;
    if let Some(named) = named.filter(|named| *named != network) {
        return Err(NetworkToServeError::NotTheInvitedNetwork { named });
    }
    let config_file = directories.network_config_file(&network);
    let invited = invited_configuration(&invitation, &config_file).map_err(unusable)?;
    let joined = joined_configuration(&network, invited, directories, filesystem)?;
    match joined.kept_in_file {
        Ok(()) => Ok(NetworkToServe::configured_here(network)),
        Err(Failure::Io { path, source }) if !is_unsafe_directory(&source) => {
            record(
                ProcessEvent::NetworkServedFromMemory {
                    network: network.clone(),
                    path,
                    source,
                }
                .into(),
            );
            Ok(NetworkToServe::held_in_memory(network, joined.config))
        }
        Err(failure) => Err(failure.into()),
    }
}

/// Wraps the refusal of an invitation that was read and names a network nobody can join.
const fn unusable(refusal: Failure) -> NetworkToServeError {
    NetworkToServeError::InvitationUnusable(NetworkCommandError(refusal))
}

/// The configuration of the network joined, and whether its file holds it.
struct Joined {
    config: NetworkConfig,
    kept_in_file: Result<(), Failure>,
}

/// Writes the network's file where none stands, else adds the invited hosts to the one that stands, which another session may have written in the same moment.
fn joined_configuration(
    network: &Handle,
    invited: NetworkConfig,
    directories: &Directories,
    filesystem: &impl NetworkFilesystem,
) -> Result<Joined, NetworkToServeError> {
    let config_file = directories.network_config_file(network);
    if let Some(standing) = standing_configuration(&config_file, filesystem)? {
        return with_invited_hosts(network, &standing, &invited, directories, filesystem);
    }
    match write_new_network_file(network, &invited, &config_file, filesystem) {
        Err(Failure::NetworkAlreadyExists {
            left_behind: None, ..
        }) => {
            let standing =
                super::read_network_config(filesystem, &config_file).map_err(Failure::from)?;
            with_invited_hosts(network, &standing, &invited, directories, filesystem)
        }
        kept_in_file => Ok(Joined {
            config: invited,
            kept_in_file,
        }),
    }
}

/// The configuration the network's file holds, none where no file stands.
fn standing_configuration(
    config_file: &Path,
    filesystem: &impl NetworkFilesystem,
) -> Result<Option<NetworkConfig>, Failure> {
    match super::read_network_config(filesystem, config_file) {
        Ok(standing) => Ok(Some(standing)),
        Err(ConfigError::Read { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
            Ok(None)
        }
        Err(refusal) => Err(refusal.into()),
    }
}

/// Adds the invited hosts to the standing configuration, writing its file only when that changes it, and refuses a file of another secret or owner.
fn with_invited_hosts(
    network: &Handle,
    standing: &NetworkConfig,
    invited: &NetworkConfig,
    directories: &Directories,
    filesystem: &impl NetworkFilesystem,
) -> Result<Joined, NetworkToServeError> {
    let config_file = directories.network_config_file(network);
    if (&standing.secret, &standing.owner) != (&invited.secret, &invited.owner) {
        return Err(NetworkToServeError::AnotherNetworkOfInvitedName {
            network: network.clone(),
            config_file,
            owner_key_file: directories.owner_key_file(network),
        });
    }
    let config = standing.with_hosts_of(invited);
    let text = config.validated_text(&config_file).map_err(Failure::from)?;
    let kept_in_file = if config == standing.with_hosts_of(standing) {
        Ok(())
    } else {
        filesystem
            .replace_file(&config_file, &text)
            .map_err(io_failure(&config_file))
    };
    Ok(Joined {
        config,
        kept_in_file,
    })
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::path::PathBuf;
    use std::sync::Mutex;

    use super::super::{NetworkAsked, WhereNoneStands, network_to_serve};
    use super::*;
    use crate::cli::cards::CardRegistryReader;
    use crate::crypto::{KEY_LEN, NetworkSecret};
    use crate::dirs::scratch::scratch_environment;
    use crate::dirs::{CardsDirectoryOverride, DirectoryFilesystem, FileTextReader};
    use crate::invite::render_invitation;
    use crate::keys::render_network_secret;
    use crate::secret_leak_forms::{SECRET_DEBUG_CASES, text_forms_of};
    use crate::seeded_draws::Draws;
    use crate::wire::{HostAddr, Version, WirePublicKey, WireRelayUrl};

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

        fn owner_user_id(&self, _path: &Path) -> io::Result<u32> {
            Ok(USER)
        }
    }

    impl FileTextReader for MountedReadOnly {
        fn read_text(&self, _path: &Path) -> io::Result<String> {
            Err(io::ErrorKind::NotFound.into())
        }
    }

    impl CardRegistryReader for MountedReadOnly {
        fn read_directory(&self, _path: &Path) -> io::Result<Vec<PathBuf>> {
            Err(io::ErrorKind::NotFound.into())
        }
    }

    impl NetworkFilesystem for MountedReadOnly {
        fn path_exists(&self, _path: &Path) -> io::Result<bool> {
            Ok(false)
        }

        fn create_new_owner_only_file(&self, _path: &Path, _contents: &str) -> io::Result<()> {
            Self::refused()
        }

        fn replace_file(&self, _path: &Path, _contents: &str) -> io::Result<()> {
            Self::refused()
        }

        fn remove_file(&self, _path: &Path) -> io::Result<()> {
            Self::refused()
        }
    }

    fn directories() -> Directories {
        Directories::establish(
            scratch_environment(Path::new("/scratch")),
            &MountedReadOnly,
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
        let told = Mutex::new(Vec::new());
        let record: &dyn Fn(Event) = &|event| {
            told.lock().unwrap().extend(event.run_record_line());
        };
        let settled = network_to_serve(
            NetworkAsked {
                command: "mcp",
                where_none_stands: WhereNoneStands::MakeOne,
                named: named.map(|name| name.parse().unwrap()),
                handed: HandedInvitation::in_environment(|name| {
                    (name == INVITATION_VARIABLE).then(|| text.into())
                }),
            },
            &directories(),
            &MountedReadOnly,
            record,
        )
        .and_then(|settled| {
            settled.made_where_new(
                &directories(),
                &MountedReadOnly,
                |bytes| bytes.fill(9),
                record,
            )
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
        let config = settled
            .configuration(&directories(), &MountedReadOnly)
            .unwrap();
        assert_eq!(settled.network().as_str(), INVITED);
        assert_eq!(settled.config_file(&directories()), None);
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
                "network handed is held in memory alone, since its file cannot be written: /scratch/c/estafette/networks/handed.toml: Read-only file system (os error 30); each start reads the invitation again, and a disk that can be written there keeps the network"
            ]
        );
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
            let [uppercase, _, lowercase] = text_forms_of(&secret);
            [
                line.get(..line.len() - 2).unwrap().to_owned(),
                line.get(..line.len() - 1).unwrap().to_owned(),
                format!("{INVITATION_PREFIX}{lowercase}"),
                format!("{INVITATION_PREFIX}{uppercase}"),
                lowercase,
            ]
            .map(|text| {
                let refusal = settled_read_only(&text, None).0.unwrap_err();
                format!("{refusal} {refusal:?}")
            })
        };
        let of_the_first_secret = refusals_of(0);

        for case in 1..SECRET_DEBUG_CASES {
            assert_eq!(refusals_of(case), of_the_first_secret, "case {case}");
        }
    }
}
