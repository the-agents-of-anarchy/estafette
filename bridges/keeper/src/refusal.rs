//! Why a verb is not answered, in the words that the one who asked passes on, and how the program then ends.

use std::fmt;
use std::io;
use std::path::PathBuf;
use std::process::ExitCode;

use estafette::argument_shown::typed_word_shown;
use estafette::cli::checks::DoctorError;
use estafette::config::ConfigError;
use estafette::dirs::{DirectoriesError, ProcessUserUnknown};
use estafette::event::{CLOCK_BEFORE_UNIX_EPOCH, ErrorCode, ExitStatus};
use estafette::handle::Handle;
use estafette::keeper::{HELD_STATUS, REFUSED_STATUS};
use estafette::program::KEEPER;
use estafette_private_entry::is_unsafe_directory;
use estafette_trace::MisplacedSecretLine;

use crate::card_files::MembersUnread;
use crate::in_the_way::{FileTextReader, told_with_its_act};
use crate::invited::InvitationNotTaken;
use crate::kept_directories::{KeptDirectoriesError, network_config_file_name};
use crate::kept_here::InvitedAndNotHere;
use crate::member_refused::{MemberRefused, kept_from_a_member_message};
use crate::network_commands::{Failure, NetworkToServeError};
use crate::network_file::NetworkFileError;

/// How the program ends where its input or its output breaks, after which a key may have been printed.
pub const STREAM_BROKEN: u8 = 1;
/// What stands for a member's name in a call where the typed one is not to be repeated.
const NAME_TO_TYPE: &str = "'<name>'";

/// What ends each refusal over a variable that the keeper reads for a server, true for whoever typed the verb and for a server that hands the refusal on, since that gave the keeper its own variables as it started.
pub const A_RUNNING_SERVER_TOO: &str =
    "A server that is running already has to be started again for it.";

/// Who reads why a verb is not answered.
pub enum Reader {
    /// The agent whose session asked for the key of the member, which can end nothing of what stands in the way and tells its person.
    AgentOf(Handle),
    /// Whoever makes a member or asks for the network, a person, their script or the server that hands the refusal on to its agent: told the cause with what ends it, as the doctor tells it.
    WhoeverHasItMended,
    /// A person who typed another verb, or the program that asked it.
    WhoeverAsked,
}

/// What keeps a verb from being answered.
pub enum Refusal {
    MisplacedSecretLine(MisplacedSecretLine),
    /// The variable for the name of the network holds what no network can be named.
    NetworkMisnamed(ErrorCode),
    ProcessUser(ProcessUserUnknown),
    Directories(KeptDirectoriesError),
    /// The words that `join` has for it.
    Member(MemberRefused),
    /// The command line gives as a member's name what no member can be named.
    MemberMisnamed(ErrorCode),
    /// The command line gives a member further names after this one.
    SeveralNamesOfAMember(Handle),
    NetworkNotSettled(NetworkToServeError),
    NetworkFile(NetworkFileError),
    MembersUnreadable(MembersUnread),
    /// The networks' directory takes no file of a new network.
    NetworksUnwritable {
        directory: PathBuf,
        source: io::Error,
    },
    /// The text handed to be kept is of another network than the one here.
    OfAnotherNetwork(Handle),
    /// An invitation names the network, and the verb needs its file, which is not here.
    InvitedAndNotHere(InvitedAndNotHere),
    DirectoryUnopened {
        path: PathBuf,
        source: io::Error,
    },
    DirectoryUnlocked {
        path: PathBuf,
        source: io::Error,
    },
    CardsUnread {
        path: PathBuf,
        source: io::Error,
    },
    CardsUnwritten {
        path: PathBuf,
        source: io::Error,
    },
    ClockBeforeUnixEpoch,
    RuntimeNotStarted(io::Error),
    /// The input broke while the key that was handed out was held.
    InputLost(io::Error),
    /// The input broke before every line of the cards to keep was read.
    CardsNotHanded(io::Error),
    OutputLost(io::Error),
    ChecksUnprinted(DoctorError),
}

impl fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MisplacedSecretLine(source) => {
                write!(formatter, "{source}. {A_RUNNING_SERVER_TOO}")
            }
            Self::ProcessUser(source) => source.fmt(formatter),
            Self::Directories(source) => source.fmt(formatter),
            Self::Member(source) => source.fmt(formatter),
            Self::MemberMisnamed(source) => source.fmt(formatter),
            Self::NetworkMisnamed(source) => {
                write!(formatter, "{source}. {A_RUNNING_SERVER_TOO}")
            }
            Self::SeveralNamesOfAMember(first) => write!(
                formatter,
                "a member has one name, so give it once: `{KEEPER} create {}`",
                name_typed_again(first)
            ),
            Self::NetworkNotSettled(source) => write!(formatter, "{source}"),
            Self::NetworkFile(source) => write!(formatter, "{source}"),
            Self::MembersUnreadable(source) => source.fmt(formatter),
            Self::NetworksUnwritable { directory, source } => write!(
                formatter,
                "cannot write a network in {}: {source}",
                directory.display()
            ),
            Self::OfAnotherNetwork(network) => write!(
                formatter,
                "The text on the standard input is of another network than `{}` here, so it was not kept.",
                network.as_str()
            ),
            Self::InvitedAndNotHere(source) => source.fmt(formatter),
            Self::DirectoryUnopened { path, source } => {
                write!(formatter, "cannot open {}: {source}", path.display())
            }
            Self::DirectoryUnlocked { path, source } => {
                write!(formatter, "cannot lock {}: {source}", path.display())
            }
            Self::CardsUnread { path, source } => {
                write!(formatter, "cannot read {}: {source}", path.display())
            }
            Self::CardsUnwritten { path, source } => {
                write!(formatter, "cannot write {}: {source}", path.display())
            }
            Self::ClockBeforeUnixEpoch => formatter.write_str(CLOCK_BEFORE_UNIX_EPOCH),
            Self::RuntimeNotStarted(source) => {
                write!(formatter, "cannot start the async runtime: {source}")
            }
            Self::InputLost(source) => {
                write!(
                    formatter,
                    "cannot read the standard input, so the key is held no more: {source}"
                )
            }
            Self::CardsNotHanded(source) => {
                write!(
                    formatter,
                    "cannot read the standard input, so no card was kept: {source}"
                )
            }
            Self::OutputLost(source) => {
                write!(formatter, "cannot write the answer: {source}")
            }
            Self::ChecksUnprinted(source) => source.fmt(formatter),
        }
    }
}

impl Refusal {
    /// The refusal in the one form that its reader has for it: to an agent, what `join` or a broken stream has no words for is told as what a person mends, the disk being asked, where there is one, which directory is in the way.
    pub fn told_to(&self, reader: &Reader, disk: Option<&impl FileTextReader>) -> String {
        match reader {
            Reader::AgentOf(member) if !self.is_told_as_it_stands() => kept_from_a_member_message(
                member,
                &disk.map_or_else(|| self.to_string(), |disk| self.with_its_act(disk)),
            ),
            Reader::WhoeverHasItMended => {
                disk.map_or_else(|| self.to_string(), |disk| self.with_its_act(disk))
            }
            Reader::AgentOf(_) | Reader::WhoeverAsked => self.to_string(),
        }
    }

    /// Whether the refusal is worded for an agent already, or follows a stream that broke, after which no agent reads it.
    const fn is_told_as_it_stands(&self) -> bool {
        matches!(
            self,
            Self::Member(_) | Self::InputLost(_) | Self::OutputLost(_) | Self::ChecksUnprinted(_)
        )
    }

    /// What stands in the way, with what a person does to end it.
    pub fn with_its_act(&self, disk: &impl FileTextReader) -> String {
        match self {
            Self::NetworkNotSettled(source) => source.with_its_act(disk),
            Self::NetworkFile(source) => source.with_its_act(disk),
            Self::Directories(KeptDirectoriesError::Base(DirectoriesError::CreationFailed {
                path,
                source,
            })) if !is_unsafe_directory(source) => told_with_its_act(self, path, source, disk),
            Self::NetworksUnwritable { directory, source } => {
                let to_be_made = directory.join(network_config_file_name(&Handle::local_network()));
                told_with_its_act(self, &to_be_made, source, disk)
            }
            Self::MisplacedSecretLine(_)
            | Self::NetworkMisnamed(_)
            | Self::ProcessUser(_)
            | Self::Directories(_)
            | Self::Member(_)
            | Self::MemberMisnamed(_)
            | Self::SeveralNamesOfAMember(_)
            | Self::MembersUnreadable(_)
            | Self::OfAnotherNetwork(_)
            | Self::InvitedAndNotHere(_)
            | Self::DirectoryUnopened { .. }
            | Self::DirectoryUnlocked { .. }
            | Self::CardsUnread { .. }
            | Self::CardsUnwritten { .. }
            | Self::ClockBeforeUnixEpoch
            | Self::RuntimeNotStarted(_)
            | Self::InputLost(_)
            | Self::CardsNotHanded(_)
            | Self::OutputLost(_)
            | Self::ChecksUnprinted(_) => self.to_string(),
        }
    }

    /// How the program ends after this refusal.
    pub fn exit_code(&self) -> ExitCode {
        ExitCode::from(match self {
            Self::Member(refused) if refused.is_of_a_held_key() => HELD_STATUS,
            Self::InputLost(_) | Self::OutputLost(_) | Self::ChecksUnprinted(_) => STREAM_BROKEN,
            Self::SeveralNamesOfAMember(_) => ExitStatus::UsageError.into(),
            Self::MisplacedSecretLine(_)
            | Self::NetworkMisnamed(_)
            | Self::ProcessUser(_)
            | Self::Directories(_)
            | Self::Member(_)
            | Self::MemberMisnamed(_)
            | Self::NetworkNotSettled(_)
            | Self::NetworkFile(_)
            | Self::MembersUnreadable(_)
            | Self::NetworksUnwritable { .. }
            | Self::OfAnotherNetwork(_)
            | Self::InvitedAndNotHere(_)
            | Self::DirectoryUnopened { .. }
            | Self::DirectoryUnlocked { .. }
            | Self::CardsNotHanded(_)
            | Self::CardsUnread { .. }
            | Self::CardsUnwritten { .. }
            | Self::ClockBeforeUnixEpoch
            | Self::RuntimeNotStarted(_) => REFUSED_STATUS,
        })
    }
}

/// The name as a call repeats it, or what stands for it where it may be a part of a secret.
fn name_typed_again(name: &Handle) -> &str {
    let name = name.as_str();
    if typed_word_shown(name) == name {
        name
    } else {
        NAME_TO_TYPE
    }
}

impl From<MemberRefused> for Refusal {
    fn from(source: MemberRefused) -> Self {
        Self::Member(source)
    }
}

impl From<KeptDirectoriesError> for Refusal {
    fn from(source: KeptDirectoriesError) -> Self {
        Self::Directories(source)
    }
}

impl From<DirectoriesError> for Refusal {
    fn from(source: DirectoriesError) -> Self {
        Self::Directories(source.into())
    }
}

impl From<NetworkToServeError> for Refusal {
    fn from(source: NetworkToServeError) -> Self {
        Self::NetworkNotSettled(source)
    }
}

impl From<Failure> for Refusal {
    fn from(source: Failure) -> Self {
        Self::NetworkNotSettled(source.into())
    }
}

impl From<InvitationNotTaken> for Refusal {
    fn from(source: InvitationNotTaken) -> Self {
        Self::NetworkNotSettled(source.into())
    }
}

impl From<NetworkFileError> for Refusal {
    fn from(source: NetworkFileError) -> Self {
        Self::NetworkFile(source)
    }
}

impl From<ConfigError> for Refusal {
    fn from(source: ConfigError) -> Self {
        Self::NetworkFile(source.into())
    }
}
