use crate::dirs::{Directories, FileTextReader, InTheWay};
use crate::file_to_send::{FileFault, FileNotSent};
use crate::handle::{Handle, HandleError};
use crate::join_at_start::ASKS_FOR_A_NAME_FOR;
use crate::net::placement::HeldPort;
use crate::node::PORT_LET_GO_WITHIN;
use crate::session_keys::{KeyLockNotMade, KeySource};
use crate::shown_card::CardRefused;
use crate::wire::MESSAGE_BODY_LIMIT_BYTES;
use estafette_trace::KEY_VARIABLE;
use serde::Serialize;
use serde::ser::Serializer;
use std::borrow::Cow;
use std::fmt;
use std::io;
use std::num::NonZeroU16;
use std::path::Path;

/// What a sender does about a message of which nobody can know whether it arrived.
pub const ASK_BEFORE_SENDING_AGAIN: &str = "Ask before you send it again.";
/// What begins the refusal of a send that was not tried.
pub const NOTHING_WAS_SENT: &str = "Nothing was sent";
/// What a sender without an answer knows of its message.
const MAY_HAVE_THE_MESSAGE: &str = "It may or may not have the message.";

/// What a refused card left undone in a session that had not joined.
const NOTHING_JOINED: &str = "Nothing was joined.";
/// What a refused card left undone in a session that has joined.
const NOTHING_CHANGED: &str = "Nothing was changed.";

/// What a session that was handed its key does in place of making a new one.
const JOIN_BY_THE_HANDED_KEY: &str = "This session was handed its key; join without new.";

/// The chosen UDP port that an endpoint of this server's own earlier join still holds, its close not ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortNotLetGo(pub NonZeroU16);

impl fmt::Display for PortNotLetGo {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "this server has not yet let UDP port {} go from its earlier join; call `join` again, without `new`, in some seconds",
            self.0
        )
    }
}

/// Why no card can be read or made, naming the directory of the cards, and what a person does about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardsKeptAway {
    pub reason: String,
    pub in_the_way: InTheWay,
    /// What a person does to have cards in another directory.
    pub elsewhere: String,
}

impl CardsKeptAway {
    /// The cards kept away for the reason, which names the directory where the system failed so to read or to make them.
    pub(crate) fn of(
        reason: String,
        directory: &Path,
        failure: &io::Error,
        directories: &Directories,
        filesystem: &(impl FileTextReader + ?Sized),
    ) -> Self {
        Self {
            reason,
            in_the_way: InTheWay::of(directory, failure, filesystem),
            elsewhere: directories.have_cards_elsewhere(),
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
        write!(formatter, "{reason}; ")?;
        match in_the_way {
            InTheWay::Closed(closed) => write!(
                formatter,
                "open {} to the user of this session",
                closed.display()
            ),
            InTheWay::Unwritable(unwritable) => write!(
                formatter,
                "let the user of this session write in {}",
                unwritable.display()
            ),
            InTheWay::OnReadOnlyDisk(standing) => {
                return write!(
                    formatter,
                    "{} is on a disk that is mounted read-only, so {elsewhere}",
                    standing.display()
                );
            }
            InTheWay::TheOneNamed => formatter.write_str(
                "make that directory if it is missing, and open it to the user of this session alone",
            ),
        }?;
        write!(formatter, "; or {elsewhere}")
    }
}

/// The closed list of failures a tool may report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorCode {
    NotJoined,
    /// The join under the name this server was started with goes on.
    StillJoining {
        name: Handle,
    },
    /// The join under the name this server was started with goes on, and has found the name in use.
    NameStillInUse {
        name: Handle,
        key: KeySource,
    },
    /// The join under the name this server was started with was refused for the reason.
    NotJoinedAtStart {
        name: Handle,
        reason: String,
    },
    /// No card here has the name, which the cards of the near ones resemble.
    CardNameUnknown {
        name: Handle,
        near: Vec<Handle>,
    },
    CardsOutOfReach(CardsKeptAway),
    /// Another session of this machine lives by the key, which came to this one from the source.
    NameInUse(KeySource),
    /// The lock that keeps the key to one session of this machine cannot be made.
    KeyLockNotMade(KeyLockNotMade),
    CardInvalid {
        doctor: DoctorCommand,
    },
    CardNotCreated {
        reason: String,
    },
    SidecarInvalid {
        doctor: DoctorCommand,
    },
    NameUnknown,
    /// This session knows no member of the name it was asked about.
    MemberUnknown,
    /// The name is this session's own, where another member's belongs.
    OwnName,
    /// This session's own name stands among those to send to.
    SentToOneself,
    /// The name is not listed, as none is in a session that has met no member while no host answers.
    NoHostAnswers(NoHostAnswers),
    NameAmbiguous,
    /// Nobody is named where the members to send to belong.
    NobodyNamed,
    /// The member has left, so it does not have the message.
    MemberLeft,
    /// No connection carried the message whole, so the member does not have it.
    Unreachable,
    /// The connection ended after the message left, before its answer came.
    AnswerLost,
    /// The member answered, and its answer does not tell whether it took the message.
    AnswerUnreadable,
    NetworkUnopened {
        doctor: DoctorCommand,
    },
    OwnPortHeld {
        network: Handle,
        held: HeldPort,
    },
    OwnPortNotLetGo {
        network: Handle,
        port: PortNotLetGo,
    },
    Timeout,
    Refused,
    /// This session is stopping, so it does nothing more and claims no card.
    SessionEnding,
    /// The stop of this session ended the send before its message left.
    SendEndedByTheStop,
    TooLarge,
    /// This session cannot send the file.
    FileNotSent(FileNotSent),
    /// The member could not write the file where it keeps what arrives.
    FileNotWritten,
    BadRequest {
        fault: String,
    },
    /// This session has joined under the name, the only one of its life.
    AlreadyJoined {
        name: Handle,
    },
    /// The file given as the member's card is none, so the session did not join.
    CardRefused(CardRefused),
    /// The file given as the card of a member that has joined is none, so what the others see stays.
    CardNotReplaced(CardRefused),
    /// This session was handed the key of its member, beside which it makes no new one.
    KeyWasHanded,
    /// This session has left the network for good to one that joined after it under its key.
    Superseded,
    ArgumentNotAName {
        argument: &'static str,
        value: String,
        rule: HandleError,
    },
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message())
    }
}

impl std::error::Error for ErrorCode {}

/// What an agent reads of a failure.
#[derive(Serialize)]
struct ErrorView {
    code: &'static str,
    message: Cow<'static, str>,
}

/// The command that checks a network with the cards directory of this run, as it is typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorCommand {
    network: Handle,
    cards_directory_option: String,
}

impl DoctorCommand {
    /// The command for the network and the cards directory of this run.
    #[must_use]
    pub fn of(network: &Handle, directories: &Directories) -> Self {
        Self {
            network: network.clone(),
            cards_directory_option: directories.cards_directory_option(),
        }
    }

    /// The network the command checks.
    pub(crate) const fn network(&self) -> &Handle {
        &self.network
    }
}

impl fmt::Display for DoctorCommand {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "`estafette doctor {}{}`",
            self.network.as_str(),
            self.cards_directory_option
        )
    }
}

/// What a session that has met no member is told where no host of its network answers, with the command that tells more.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoHostAnswers {
    pub doctor: DoctorCommand,
}

impl fmt::Display for NoHostAnswers {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "no host of this network answers this session, and this session has met no member since its start. It goes on trying by itself and sees the others once a host answers; {} in a shell tells more",
            self.doctor
        )
    }
}

impl ErrorCode {
    /// The stable code that names this failure on the wire and to an agent.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::NotJoined
            | Self::StillJoining { .. }
            | Self::NameStillInUse { .. }
            | Self::NotJoinedAtStart { .. } => "not_joined",
            Self::CardNameUnknown { .. }
            | Self::CardsOutOfReach(_)
            | Self::NameUnknown
            | Self::MemberUnknown
            | Self::NoHostAnswers(_) => "name_unknown",
            Self::NameInUse(_) => "name_in_use",
            Self::CardInvalid { .. } => "card_invalid",
            Self::CardNotCreated { .. } => "card_not_created",
            Self::SidecarInvalid { .. } => "sidecar_invalid",
            Self::NameAmbiguous => "name_ambiguous",
            Self::MemberLeft
            | Self::Unreachable
            | Self::AnswerLost
            | Self::KeyLockNotMade(_)
            | Self::NetworkUnopened { .. }
            | Self::OwnPortHeld { .. }
            | Self::OwnPortNotLetGo { .. } => "unreachable",
            Self::Timeout => "timeout",
            Self::Refused
            | Self::SessionEnding
            | Self::SendEndedByTheStop
            | Self::FileNotWritten
            | Self::AnswerUnreadable => "refused",
            Self::TooLarge
            | Self::FileNotSent(FileNotSent {
                fault: FileFault::TooLarge { .. },
                ..
            }) => "too_large",
            Self::Superseded => "superseded",
            Self::CardRefused(_) | Self::CardNotReplaced(_) => "card_refused",
            Self::BadRequest { .. }
            | Self::OwnName
            | Self::SentToOneself
            | Self::NobodyNamed
            | Self::AlreadyJoined { .. }
            | Self::KeyWasHanded
            | Self::FileNotSent(FileNotSent {
                fault:
                    FileFault::NotAWholePath
                    | FileFault::NoRegularFile
                    | FileFault::Unreadable { .. }
                    | FileFault::NameRefused(_),
                ..
            })
            | Self::ArgumentNotAName { .. } => "bad_request",
        }
    }

    /// Whether a send may end in this failure though its message arrived.
    #[must_use]
    pub const fn may_follow_an_arrival(&self) -> bool {
        match self {
            Self::Timeout | Self::AnswerLost | Self::AnswerUnreadable => true,
            Self::NotJoined
            | Self::StillJoining { .. }
            | Self::NameStillInUse { .. }
            | Self::NotJoinedAtStart { .. }
            | Self::CardNameUnknown { .. }
            | Self::CardsOutOfReach(_)
            | Self::NameInUse(_)
            | Self::KeyLockNotMade(_)
            | Self::CardInvalid { .. }
            | Self::CardNotCreated { .. }
            | Self::SidecarInvalid { .. }
            | Self::NameUnknown
            | Self::MemberUnknown
            | Self::OwnName
            | Self::SentToOneself
            | Self::NoHostAnswers(_)
            | Self::NameAmbiguous
            | Self::NobodyNamed
            | Self::MemberLeft
            | Self::Unreachable
            | Self::NetworkUnopened { .. }
            | Self::OwnPortHeld { .. }
            | Self::OwnPortNotLetGo { .. }
            | Self::Refused
            | Self::SessionEnding
            | Self::SendEndedByTheStop
            | Self::TooLarge
            | Self::FileNotSent(_)
            | Self::FileNotWritten
            | Self::BadRequest { .. }
            | Self::AlreadyJoined { .. }
            | Self::CardRefused(_)
            | Self::CardNotReplaced(_)
            | Self::KeyWasHanded
            | Self::Superseded
            | Self::ArgumentNotAName { .. } => false,
        }
    }

    /// The sentence that tells the caller what the failure means.
    fn message(&self) -> Cow<'static, str> {
        match self {
            Self::NotJoined => Cow::Borrowed("Join first, with the name you were given."),
            Self::StillJoining { name } => Cow::Owned(format!(
                "This session has not joined yet: it is joining as {}, the name it was started with. Call this again shortly.",
                name.as_str()
            )),
            Self::NameStillInUse { name, key } => Cow::Owned(still_in_use_message(name, *key)),
            Self::NotJoinedAtStart { name, reason } => Cow::Owned(format!(
                "This session was started to join as {} and did not: {reason} `join` is open to you.",
                name.as_str()
            )),
            Self::CardNameUnknown { name, near } => Cow::Owned(name_unknown_message(name, near)),
            Self::NameInUse(key) => in_use_message(*key),
            Self::KeyLockNotMade(failure) => {
                Cow::Owned(format!("This session did not join: {failure}."))
            }
            Self::CardInvalid { doctor } => Cow::Owned(format!(
                "A card's file here cannot be read, is damaged, or is for another network. {doctor} in a shell names it."
            )),
            Self::CardNotCreated { reason } => Cow::Owned(reason.clone()),
            Self::CardsOutOfReach(kept_away) => Cow::Owned(kept_away.to_string()),
            Self::SidecarInvalid { doctor } => Cow::Owned(format!(
                "This card's key file is missing or cannot be used. {doctor} in a shell names the file and the fault."
            )),
            Self::NameUnknown => {
                Cow::Borrowed("No member here has that name. `peers` tells who is here.")
            }
            Self::MemberUnknown => Cow::Borrowed(
                "This session knows no member of that name. `peers` without a name tells who is here.",
            ),
            Self::OwnName => Cow::Borrowed(
                "That is your own name. Give the name of another member; `peers` without a name tells who is here.",
            ),
            Self::SentToOneself => Cow::Borrowed(
                "Nothing was sent, since your own name is in `to`. Name other members alone; `peers` tells who is here.",
            ),
            Self::NoHostAnswers(no_host_answers) => {
                Cow::Owned(format!("{NOTHING_WAS_SENT}: {no_host_answers}."))
            }
            Self::NameAmbiguous => Cow::Borrowed(
                "More than one member has that name, so nothing was sent. Send it again shortly.",
            ),
            Self::NobodyNamed => Cow::Borrowed(
                "Nobody is named in `to`, so nothing was sent. Name at least one member; `peers` tells who is here.",
            ),
            Self::MemberLeft => Cow::Borrowed(
                "That member has left, so it does not have what you sent, and nothing waits for it. Send it again once `peers` tells that it is here.",
            ),
            Self::Unreachable => Cow::Borrowed(
                "Could not reach that member, so it does not have what you sent, and nothing waits for it. Send it again once `peers` tells that it is here.",
            ),
            Self::AnswerLost => Cow::Owned(format!(
                "The connection to that member ended before it answered. {MAY_HAVE_THE_MESSAGE} {ASK_BEFORE_SENDING_AGAIN}"
            )),
            Self::NetworkUnopened { doctor } => Cow::Owned(format!(
                "This session could not join the network {}. {doctor} in a shell tells why (the installer puts it at `~/.local/bin/estafette`).",
                doctor.network().as_str()
            )),
            Self::Timeout => Cow::Owned(format!(
                "That member did not acknowledge in time. {MAY_HAVE_THE_MESSAGE} {ASK_BEFORE_SENDING_AGAIN}"
            )),
            Self::AnswerUnreadable => Cow::Owned(format!(
                "That member's answer could not be read. {MAY_HAVE_THE_MESSAGE} {ASK_BEFORE_SENDING_AGAIN}"
            )),
            Self::Refused => Cow::Borrowed(
                "That member refused what you sent, as it does while it stops or restarts, so it does not have it, and nothing waits for it. Send it again shortly.",
            ),
            Self::SessionEnding => Cow::Borrowed(
                "This session is ending, so nothing was done. Once the server is started again, a new session joins by `join` with the same name.",
            ),
            Self::SendEndedByTheStop => Cow::Borrowed(
                "This session is ending, so it was not sent. Once the server is started again, a new session joins by `join` with the same name.",
            ),
            Self::TooLarge => Cow::Owned(format!(
                "The message is over the limit of {MESSAGE_BODY_LIMIT_BYTES} bytes, so nothing was sent. Send it in parts."
            )),
            Self::FileNotSent(refusal) => Cow::Owned(refusal.to_string()),
            Self::FileNotWritten => Cow::Borrowed(
                "That member's estafette could not write the file on its machine, so it does not have it. Tell that member by `send`, and send the file again once its disk takes it.",
            ),
            Self::BadRequest { fault } => Cow::Owned(fault.clone()),
            Self::AlreadyJoined { name } => Cow::Owned(already_joined_message(name)),
            Self::CardRefused(refusal) => Cow::Owned(format!("{refusal} {NOTHING_JOINED}")),
            Self::CardNotReplaced(refusal) => Cow::Owned(format!("{refusal} {NOTHING_CHANGED}")),
            Self::KeyWasHanded => Cow::Borrowed(JOIN_BY_THE_HANDED_KEY),
            Self::Superseded => Cow::Borrowed(
                "This key is in use by a session that joined after this one, so this one has left the network. If that session is not you, tell your user. Once it has ended, this session can join again when its estafette server is started anew.",
            ),
            Self::OwnPortHeld { network, held } => Cow::Owned(format!(
                "{} If your own session on it just ended, call `join` again, without `new`, in {} seconds. Else do not end that process yourself: tell your user, who can end it or start this server with another `--udp-port`.",
                not_joined_over(network, held),
                PORT_LET_GO_WITHIN.as_secs()
            )),
            Self::OwnPortNotLetGo { network, port } => Cow::Owned(not_joined_over(network, port)),
            Self::ArgumentNotAName {
                argument,
                value,
                rule,
            } => Cow::Owned(format!("invalid value '{value}' for '{argument}': {rule}")),
        }
    }
}

/// That a session did not join the network, over its chosen port.
fn not_joined_over(network: &Handle, port: &dyn fmt::Display) -> String {
    format!(
        "This session did not join the network {}: {port}.",
        network.as_str()
    )
}

/// What a session is told whose key another session of this machine lives by, and what helps where the key came to it so.
fn in_use_message(key: KeySource) -> Cow<'static, str> {
    match key {
        KeySource::CardFile => Cow::Borrowed(
            "Another running session here has that name. Do not end it yourself: tell your user, and ask for another name. A session that died has already freed its name.",
        ),
        KeySource::Handed => Cow::Owned(format!(
            "Another running session here has the key that this one was handed, so another name does not help. Do not end it yourself: tell your user, and if you are to be somebody else, ask to be started with `env -u {KEY_VARIABLE}` before the command. A session that died has already freed its key."
        )),
    }
}

/// What a session is told whose join at the start goes on and has found the key in use, and what it can do where the key came to it so.
fn still_in_use_message(name: &Handle, key: KeySource) -> String {
    let (found, once_free, act) = match key {
        KeySource::CardFile => (
            "that name in use",
            "the name is free",
            ", or call `join` with another name",
        ),
        KeySource::Handed => ("the key it was handed in use", "the key is free", ""),
    };
    format!(
        "This session has not joined yet: it was started to join as {} and found {found} by another running session here, as one that was just closed keeps it until it ends. It joins once {once_free}, and asks for {} seconds from its start. Call this again shortly{act}.",
        name.as_str(),
        ASKS_FOR_A_NAME_FOR.as_secs()
    )
}

/// What a session that has joined under the name is told when it asks for another.
fn already_joined_message(name: &Handle) -> String {
    format!(
        "This server has joined as {} and keeps that name until it ends. If that is your name, go on. If you have another, you need a server started for your own session, which your user can do.",
        name.as_str()
    )
}

/// What is told of a name that no card here has, with the names near it, what to do where the name was a member's before, and how a new name gets its card.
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
        "No card here has the name `{name}`.{near} If {name} was a member before, tell your user, and do not join as {name}. If the name is new, call `join` again with `new: true`."
    )
}

impl Serialize for ErrorCode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        ErrorView {
            code: self.code(),
            message: self.message(),
        }
        .serialize(serializer)
    }
}

#[cfg(test)]
pub mod tests {
    use std::num::NonZeroU16;

    use super::*;
    use crate::shown_card::CardFault;
    use serde_json::{Value, json};

    /// The command for the network of that name in a run that keeps its cards in the default directory.
    pub fn doctor_of_the_default_cards(network: &str) -> DoctorCommand {
        DoctorCommand {
            network: network.parse().unwrap(),
            cards_directory_option: String::new(),
        }
    }

    /// What a session reads that has left the network to a later one of its key, as part 7 of spec/what-estafette-is-handed.md words it.
    pub const SPEC_SUPERSEDED: &str = "This key is in use by a session that joined after this one, so this one has left the network. If that session is not you, tell your user. Once it has ended, this session can join again when its estafette server is started anew.";

    /// What an agent reads of a name that no card here has, with the sentence on the names near it, empty where none is.
    pub fn told_that_no_card_has(name: &str, near: &str) -> Value {
        json!({
            "code": "name_unknown",
            "message": format!(
                "No card here has the name `{name}`.{near} If {name} was a member before, tell your user, and do not join as {name}. If the name is new, call `join` again with `new: true`."
            )
        })
    }

    /// Asserts the code and the message an agent reads of the error.
    fn assert_renders(error: &ErrorCode, code: &str, message: &str) {
        assert_eq!(
            serde_json::to_value(error).unwrap(),
            json!({ "code": code, "message": message })
        );
    }

    #[test]
    fn an_error_prints_its_message_alone_for_the_operator() {
        assert_eq!(
            ErrorCode::NameInUse(KeySource::CardFile).to_string(),
            "Another running session here has that name. Do not end it yourself: tell your user, and ask for another name. A session that died has already freed its name."
        );
    }

    #[test]
    fn a_key_is_handed_in_point_1a_a_handed_key_in_use_is_told_with_the_way_to_be_somebody_else_and_no_other_name()
     {
        assert_renders(
            &ErrorCode::NameInUse(KeySource::Handed),
            "name_in_use",
            "Another running session here has the key that this one was handed, so another name does not help. Do not end it yourself: tell your user, and if you are to be somebody else, ask to be started with `env -u ESTAFETTE_KEY` before the command. A session that died has already freed its key.",
        );
        assert_renders(
            &ErrorCode::NameStillInUse {
                name: "amy".parse().unwrap(),
                key: KeySource::Handed,
            },
            "not_joined",
            "This session has not joined yet: it was started to join as amy and found the key it was handed in use by another running session here, as one that was just closed keeps it until it ends. It joins once the key is free, and asks for 30 seconds from its start. Call this again shortly.",
        );
    }

    #[test]
    fn member_wishes_decision_7_a_held_port_keeps_the_code_of_a_failed_join_and_names_the_port_and_both_ways_out()
     {
        let network: Handle = "acme".parse().unwrap();
        let held = ErrorCode::OwnPortHeld {
            network: network.clone(),
            held: HeldPort(NonZeroU16::new(4242).unwrap()),
        };
        let failed_join = ErrorCode::NetworkUnopened {
            doctor: doctor_of_the_default_cards(network.as_str()),
        };

        assert_eq!(held.code(), failed_join.code());
        assert_eq!(
            held.to_string(),
            "This session did not join the network acme: another process holds UDP port 4242. If your own session on it just ended, call `join` again, without `new`, in 10 seconds. Else do not end that process yourself: tell your user, who can end it or start this server with another `--udp-port`."
        );
    }

    #[test]
    fn session_from_what_it_is_handed_decision_3_cards_out_of_reach_are_not_found_and_the_reason_is_told()
     {
        let out_of_reach = ErrorCode::CardsOutOfReach(CardsKeptAway {
            reason: "the reason".to_owned(),
            in_the_way: InTheWay::TheOneNamed,
            elsewhere: "go elsewhere".to_owned(),
        });

        assert_eq!(out_of_reach.code(), "name_unknown");
        assert_eq!(
            out_of_reach.to_string(),
            "the reason; make that directory if it is missing, and open it to the user of this session alone; or go elsewhere"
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
                    "the reason; {} is on a disk that is mounted read-only, so go elsewhere",
                    standing.display()
                )
            );
        }
    }

    #[test]
    fn every_error_renders_its_code_of_spec_3_10_with_its_message_of_member_wishes_decision_2() {
        let expected = [
            (
                ErrorCode::NotJoined,
                "not_joined",
                "Join first, with the name you were given.",
            ),
            (
                ErrorCode::CardNameUnknown {
                    name: "sara".parse().unwrap(),
                    near: vec!["sarah".parse().unwrap(), "tara".parse().unwrap()],
                },
                "name_unknown",
                "No card here has the name `sara`. Near it are: sarah, tara. If sara was a member before, tell your user, and do not join as sara. If the name is new, call `join` again with `new: true`.",
            ),
            (
                ErrorCode::NameInUse(KeySource::CardFile),
                "name_in_use",
                "Another running session here has that name. Do not end it yourself: tell your user, and ask for another name. A session that died has already freed its name.",
            ),
            (
                ErrorCode::CardInvalid {
                    doctor: doctor_of_the_default_cards("acme"),
                },
                "card_invalid",
                "A card's file here cannot be read, is damaged, or is for another network. `estafette doctor acme` in a shell names it.",
            ),
            (
                ErrorCode::CardNotCreated {
                    reason: "the reason alone".to_owned(),
                },
                "card_not_created",
                "the reason alone",
            ),
            (
                ErrorCode::SidecarInvalid {
                    doctor: doctor_of_the_default_cards("acme"),
                },
                "sidecar_invalid",
                "This card's key file is missing or cannot be used. `estafette doctor acme` in a shell names the file and the fault.",
            ),
            (
                ErrorCode::NameUnknown,
                "name_unknown",
                "No member here has that name. `peers` tells who is here.",
            ),
            (
                ErrorCode::NameAmbiguous,
                "name_ambiguous",
                "More than one member has that name, so nothing was sent. Send it again shortly.",
            ),
            (
                ErrorCode::Unreachable,
                "unreachable",
                "Could not reach that member, so it does not have what you sent, and nothing waits for it. Send it again once `peers` tells that it is here.",
            ),
            (
                ErrorCode::AnswerLost,
                "unreachable",
                "The connection to that member ended before it answered. It may or may not have the message. Ask before you send it again.",
            ),
            (
                ErrorCode::NetworkUnopened {
                    doctor: doctor_of_the_default_cards("acme"),
                },
                "unreachable",
                "This session could not join the network acme. `estafette doctor acme` in a shell tells why (the installer puts it at `~/.local/bin/estafette`).",
            ),
            (
                ErrorCode::Timeout,
                "timeout",
                "That member did not acknowledge in time. It may or may not have the message. Ask before you send it again.",
            ),
            (
                ErrorCode::Refused,
                "refused",
                "That member refused what you sent, as it does while it stops or restarts, so it does not have it, and nothing waits for it. Send it again shortly.",
            ),
            (
                ErrorCode::SessionEnding,
                "refused",
                "This session is ending, so nothing was done. Once the server is started again, a new session joins by `join` with the same name.",
            ),
            (
                ErrorCode::AnswerUnreadable,
                "refused",
                "That member's answer could not be read. It may or may not have the message. Ask before you send it again.",
            ),
            (
                ErrorCode::TooLarge,
                "too_large",
                "The message is over the limit of 1048576 bytes, so nothing was sent. Send it in parts.",
            ),
        ];
        for (error, code, message) in expected {
            assert_renders(&error, code, message);
        }
    }

    #[test]
    fn doubled_key_decision_8_a_session_that_left_to_a_later_one_is_told_so_whom_to_tell_and_its_way_back()
     {
        assert_renders(&ErrorCode::Superseded, "superseded", SPEC_SUPERSEDED);
    }

    #[test]
    fn a_member_shows_a_card_decision_1_a_refused_card_has_one_code_and_its_own_sentence_with_what_was_not_done()
     {
        let refusal = CardRefused {
            path: "/cards/anna.card.md".into(),
            fault: CardFault::Blank,
        };

        assert_renders(
            &ErrorCode::CardRefused(refusal.clone()),
            "card_refused",
            &format!("{refusal} Nothing was joined."),
        );
        assert_renders(
            &ErrorCode::CardNotReplaced(refusal.clone()),
            "card_refused",
            &format!("{refusal} Nothing was changed."),
        );
    }

    #[test]
    fn told_at_a_refusal_decision_13_a_name_unlisted_since_no_host_answers_keeps_its_code_and_is_told_of_the_host()
     {
        assert_renders(
            &ErrorCode::NoHostAnswers(NoHostAnswers {
                doctor: doctor_of_the_default_cards("acme"),
            }),
            ErrorCode::NameUnknown.code(),
            "Nothing was sent: no host of this network answers this session, and this session has met no member since its start. It goes on trying by itself and sees the others once a host answers; `estafette doctor acme` in a shell tells more.",
        );
    }

    #[test]
    fn five_tools_decision_2_only_a_send_whose_message_had_left_whole_and_got_no_word_back_may_have_arrived()
     {
        for unknown in [
            ErrorCode::Timeout,
            ErrorCode::AnswerLost,
            ErrorCode::AnswerUnreadable,
        ] {
            assert!(unknown.may_follow_an_arrival(), "{unknown:?}");
        }
        for certain in [
            ErrorCode::NotJoined,
            ErrorCode::SessionEnding,
            ErrorCode::SendEndedByTheStop,
            ErrorCode::NameUnknown,
            ErrorCode::NameAmbiguous,
            ErrorCode::TooLarge,
            ErrorCode::Unreachable,
            ErrorCode::Refused,
            ErrorCode::Superseded,
        ] {
            assert!(!certain.may_follow_an_arrival(), "{certain:?}");
        }
    }

    #[test]
    fn every_refusal_of_an_input_is_bad_request_and_tells_what_is_wrong_with_it() {
        let expected = [
            (
                ErrorCode::BadRequest {
                    fault: "`message` is missing; a text belongs there.".to_owned(),
                },
                "`message` is missing; a text belongs there.",
            ),
            (
                ErrorCode::AlreadyJoined {
                    name: "amy".parse().unwrap(),
                },
                "This server has joined as amy and keeps that name until it ends. If that is your name, go on. If you have another, you need a server started for your own session, which your user can do.",
            ),
            (
                ErrorCode::KeyWasHanded,
                "This session was handed its key; join without new.",
            ),
            (
                ErrorCode::ArgumentNotAName {
                    argument: "name",
                    value: "Ana".to_owned(),
                    rule: HandleError::NotAHandle,
                },
                "invalid value 'Ana' for 'name': a name starts with a lowercase letter and holds only lowercase letters, digits and hyphens, at most 32 characters",
            ),
        ];
        for (error, message) in expected {
            assert_renders(&error, "bad_request", message);
        }
    }
}
