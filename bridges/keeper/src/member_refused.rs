//! Why the keeper hands out no key and makes no member, in the words that an agent reads of it.

use std::fmt;
use std::io;
use std::path::Path;

use estafette::event::NameInUse;
use estafette::handle::Handle;
use estafette::program::KEEPER;
use estafette::session_keys::KeySource;

use crate::in_the_way::{FileTextReader, InTheWay, LinkToNothing};
use crate::kept_directories::KeptDirectories;
use crate::refusal::A_RUNNING_SERVER_TOO;

/// Why no key is handed out under a name, or no member made of it.
#[derive(Debug)]
pub enum MemberRefused {
    /// Another session lives by the key.
    Held,
    /// Another session holds the key that stands under the name without a member, as one that makes the member does.
    HeldWithoutAMember { name: Handle },
    /// No member kept has the name, which the near ones resemble.
    NameUnknown { name: Handle, near: Vec<Handle> },
    /// Neither a card of the name nor the making of one can be had from the disk.
    CardsOutOfReach {
        name: Handle,
        kept_away: CardsKeptAway,
    },
    /// The name of the card or of the key is that of a link whose file is not there.
    LinkedToNothing { name: Handle, link: LinkToNothing },
    /// The card of the name or the key beside it is none, as the command tells more of.
    Unusable { doctor: DoctorOfTheFiles },
    /// The member was not made, for the reason.
    NotMade { reason: String },
}

impl MemberRefused {
    /// Whether a living session holds the member's key.
    pub const fn is_of_a_held_key(&self) -> bool {
        match self {
            Self::Held | Self::HeldWithoutAMember { .. } => true,
            Self::NameUnknown { .. }
            | Self::CardsOutOfReach { .. }
            | Self::LinkedToNothing { .. }
            | Self::Unusable { .. }
            | Self::NotMade { .. } => false,
        }
    }
}

impl fmt::Display for MemberRefused {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Held => NameInUse::Here(KeySource::NotHanded).fmt(formatter),
            Self::HeldWithoutAMember { name } => write!(
                formatter,
                "No member named {} was made, since another running session holds its key. Try again shortly.",
                name.as_str()
            ),
            Self::NameUnknown { name, near } => {
                formatter.write_str(&name_unknown_message(name, near))
            }
            Self::CardsOutOfReach { name, kept_away } => {
                formatter.write_str(&kept_from_a_member_message(name, kept_away))
            }
            Self::LinkedToNothing { name, link } => {
                formatter.write_str(&kept_from_a_member_message(name, link))
            }
            Self::NotMade { reason } => formatter.write_str(reason),
            Self::Unusable { doctor } => write!(
                formatter,
                "What is kept under that name cannot be used. Tell your user: {doctor} names the fault."
            ),
        }
    }
}

/// The keeper's own command that checks the files of a network, as it is typed for the directories of this run.
#[derive(Debug)]
pub struct DoctorOfTheFiles {
    typed: String,
}

impl DoctorOfTheFiles {
    /// The command for the network and the directories.
    pub fn of(network: &Handle, directories: &KeptDirectories) -> Self {
        Self {
            typed: format!(
                "`{}{KEEPER} doctor`",
                directories.settings_for_the_keeper(network)
            ),
        }
    }
}

impl fmt::Display for DoctorOfTheFiles {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.typed)
    }
}

/// Why no card can be read or made, naming the directory of the cards, and what a person does about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardsKeptAway {
    pub reason: String,
    /// None where the failure is of no mode and no read-only disk, so that only another place helps.
    pub in_the_way: Option<InTheWay>,
    /// What a person does to have cards in another directory.
    pub elsewhere: String,
}

impl CardsKeptAway {
    /// The cards kept away for the reason, which names the directory where the system failed so to read or to make them.
    pub fn of(
        reason: String,
        directory: &Path,
        failure: &io::Error,
        filesystem: &(impl FileTextReader + ?Sized),
    ) -> Self {
        Self {
            reason,
            in_the_way: InTheWay::of(directory, failure, filesystem),
            elsewhere: KeptDirectories::have_cards_elsewhere(),
        }
    }
}

impl fmt::Display for CardsKeptAway {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            reason,
            in_the_way,
            elsewhere,
        } = self;
        let Some(in_the_way) = in_the_way else {
            return write!(formatter, "{reason}; {elsewhere}. {A_RUNNING_SERVER_TOO}");
        };
        let joined_by = match in_the_way {
            InTheWay::OnReadOnlyDisk(_) => ", so ",
            InTheWay::Closed(_) | InTheWay::Unwritable(_) | InTheWay::ClosedItself(_) => "; or ",
        };
        write!(
            formatter,
            "{reason}; {in_the_way}{joined_by}{elsewhere}. {A_RUNNING_SERVER_TOO}"
        )
    }
}

/// What is told of a name whose member nobody can find or make before a person has ended the cause.
pub fn kept_from_a_member_message(name: &Handle, cause: &impl fmt::Display) -> String {
    let cause = cause.to_string();
    let cause = cause.strip_suffix('.').unwrap_or(&cause);
    format!(
        "No member named {} can be found or made until a person mends this: {cause}.",
        name.as_str()
    )
}

/// What is told of a name that no member kept has, with the names near it, what to do where the name was a member's before, and how a new name gets its member.
fn name_unknown_message(name: &Handle, near: &[Handle]) -> String {
    let name = name.as_str();
    let near = match near {
        [] => String::new(),
        [one] => format!(" Near it is: {}.", one.as_str()),
        several => format!(
            " Near it are: {}.",
            several
                .iter()
                .map(Handle::as_str)
                .collect::<Vec<&str>>()
                .join(", ")
        ),
    };
    format!(
        "No member named `{name}` is kept.{near} If {name} was a member before, tell your user, and do not join as {name}. If the name is new, call `join` again with `new: true`."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_from_what_it_is_handed_decision_3_cards_out_of_reach_are_not_found_and_the_reason_is_told()
     {
        let out_of_reach = MemberRefused::CardsOutOfReach {
            name: "sara".parse().unwrap(),
            kept_away: CardsKeptAway {
                reason: "the reason".to_owned(),
                in_the_way: Some(InTheWay::ClosedItself("/cards".into())),
                elsewhere: "go elsewhere".to_owned(),
            },
        };

        assert_eq!(
            out_of_reach.to_string(),
            "No member named sara can be found or made until a person mends this: the reason; open /cards to the user of this session alone; or go elsewhere. A server that is running already has to be started again for it."
        );
    }

    /// A file system on which this directory stands, with every one above it and nothing beneath it.
    struct StandsDownTo(&'static Path);

    impl FileTextReader for StandsDownTo {
        fn read_text(&self, _path: &Path) -> io::Result<String> {
            Err(io::ErrorKind::NotFound.into())
        }

        fn path_exists(&self, path: &Path) -> io::Result<bool> {
            Ok(self.0.starts_with(path))
        }

        fn is_a_link(&self, _path: &Path) -> bool {
            false
        }
    }

    #[test]
    fn told_at_a_refusal_decision_7_cards_on_a_read_only_disk_are_told_of_the_directory_that_stands_there_and_of_another_place_alone()
     {
        let cards = Path::new("/volume/cards/local");
        for standing in cards.ancestors() {
            let read_only = io::ErrorKind::ReadOnlyFilesystem.into();
            let kept_away = CardsKeptAway {
                reason: "the reason".to_owned(),
                in_the_way: InTheWay::of(cards, &read_only, &StandsDownTo(standing)),
                elsewhere: "go elsewhere".to_owned(),
            };

            assert_eq!(
                kept_away.to_string(),
                format!(
                    "the reason; {} is on a disk that is mounted read-only, so go elsewhere. A server that is running already has to be started again for it.",
                    standing.display()
                )
            );
        }
    }

    #[test]
    fn a_name_without_a_member_and_a_file_that_is_no_card_or_key_each_tell_what_an_agent_does() {
        let refused = [
            (
                MemberRefused::NameUnknown {
                    name: "sara".parse().unwrap(),
                    near: vec!["sarah".parse().unwrap(), "tara".parse().unwrap()],
                },
                "No member named `sara` is kept. Near it are: sarah, tara. If sara was a member before, tell your user, and do not join as sara. If the name is new, call `join` again with `new: true`.",
            ),
            (
                MemberRefused::Unusable {
                    doctor: DoctorOfTheFiles {
                        typed: "`estafette-keeper doctor`".to_owned(),
                    },
                },
                "What is kept under that name cannot be used. Tell your user: `estafette-keeper doctor` names the fault.",
            ),
        ];

        for (refusal, told) in refused {
            assert_eq!(refusal.to_string(), told);
            assert!(!refusal.is_of_a_held_key(), "{told}");
        }
    }
}
