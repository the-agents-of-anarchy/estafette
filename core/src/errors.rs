use crate::dirs::{Directories, FileTextReader, InTheWay};
use crate::file_to_send::{FileFault, FileNotSent};
use crate::handle::{Handle, HandleError};
use crate::join_at_start::{ASKS_FOR_A_NAME_FOR, NotHandedOver};
use crate::keeper::Keeper;
use crate::program::Program;
use crate::refused_join::{Lack, RefusedJoin};
use crate::session_keys::KeySource;
use crate::session_start::KEEPER_FAILED;
use crate::shown_card::CardRefused;
use crate::wire::MESSAGE_BODY_LIMIT_BYTES;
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
    /// None where the failure is of no mode and no read-only disk, so that only another place helps.
    pub in_the_way: Option<InTheWay>,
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
        let Some(in_the_way) = in_the_way else {
            return write!(formatter, "{reason}; {elsewhere}");
        };
        let joined_by = match in_the_way {
            InTheWay::OnReadOnlyDisk(_) => ", so ",
            InTheWay::Closed(_) | InTheWay::Unwritable(_) | InTheWay::ClosedItself(_) => "; or ",
        };
        write!(formatter, "{reason}; {in_the_way}{joined_by}{elsewhere}")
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
    /// A join that the agent called for under the name goes on and has what the one before it lacked.
    JoiningAgain {
        name: Handle,
    },
    /// The join under the name this server was started with goes on, and has found the name in use.
    NameStillInUse {
        name: Handle,
        key: KeySource,
    },
    /// The join under the name this server was started with goes on, and its keeper has not handed over yet what it needs, for the cause.
    KeeperStillFails {
        name: Handle,
        cause: NotHandedOver,
    },
    /// The join under the name this server was started with was refused for the reason.
    NotJoinedAtStart {
        name: Handle,
        reason: String,
    },
    /// A join was refused past the words of its call.
    JoinRefused(RefusedJoin),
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

/// The network a session serves, as its agent is told of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetworkServed {
    /// By the name it has on this machine.
    Named(Handle),
    /// As the one of a session that names a keeper, by no name, since the agent has no use for the one that the keeper tells.
    OfAKeeper,
}

impl fmt::Display for NetworkServed {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Named(network) => write!(formatter, "the network {}", network.as_str()),
            Self::OfAKeeper => formatter.write_str("its network"),
        }
    }
}

/// The command that checks a network from where this run has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorCommand {
    network: NetworkServed,
    typed: String,
}

impl DoctorCommand {
    /// The command of the program for the network and the cards directory of this run.
    #[must_use]
    pub fn of(program: Program, network: &Handle, directories: &Directories) -> Self {
        Self {
            network: NetworkServed::Named(network.clone()),
            typed: match program {
                Program::Estafette => format!(
                    "{program} doctor {}{}",
                    network.as_str(),
                    directories.cards_directory_option()
                ),
                Program::Keeper => {
                    format!(
                        "{}{program} doctor",
                        directories.settings_for_the_keeper(network)
                    )
                }
            },
        }
    }

    /// The command for the network that the keeper keeps.
    #[must_use]
    pub fn asking(keeper: &Keeper) -> Self {
        Self {
            network: NetworkServed::OfAKeeper,
            typed: format!("{} doctor {}", Program::Estafette, keeper.option()),
        }
    }

    /// The network the command checks.
    pub(crate) const fn network(&self) -> &NetworkServed {
        &self.network
    }
}

impl fmt::Display for DoctorCommand {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "`{}`", self.typed)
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
            | Self::JoiningAgain { .. }
            | Self::NameStillInUse { .. }
            | Self::NotJoinedAtStart { .. } => "not_joined",
            Self::JoinRefused(refusal) => refusal.code(),
            Self::KeeperStillFails { .. } => KEEPER_FAILED,
            Self::NameUnknown | Self::MemberUnknown | Self::NoHostAnswers(_) => "name_unknown",
            Self::NameAmbiguous => "name_ambiguous",
            Self::MemberLeft | Self::Unreachable | Self::AnswerLost => "unreachable",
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
            | Self::JoiningAgain { .. }
            | Self::NameStillInUse { .. }
            | Self::KeeperStillFails { .. }
            | Self::NotJoinedAtStart { .. }
            | Self::JoinRefused(_)
            | Self::NameUnknown
            | Self::MemberUnknown
            | Self::OwnName
            | Self::SentToOneself
            | Self::NoHostAnswers(_)
            | Self::NameAmbiguous
            | Self::NobodyNamed
            | Self::MemberLeft
            | Self::Unreachable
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
            Self::JoiningAgain { name } => Cow::Owned(format!(
                "This session has not joined yet: it is joining as {}. Call this again shortly.",
                name.as_str()
            )),
            Self::NameStillInUse { name, key } => Cow::Owned(still_in_use_message(name, *key)),
            Self::KeeperStillFails { name, cause } => {
                Cow::Owned(keeper_still_fails_message(name, cause))
            }
            Self::NotJoinedAtStart { name, reason } => Cow::Owned(format!(
                "This session was started to join as {} and did not: {reason} `join` is open to you.",
                name.as_str()
            )),
            Self::JoinRefused(refusal) => Cow::Owned(refusal.to_string()),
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
                "That member's estafette could not write the file on its machine, so it does not have it. Tell that member by `send`, and send the file again once that is mended.",
            ),
            Self::BadRequest { fault } => Cow::Owned(fault.clone()),
            Self::AlreadyJoined { name } => Cow::Owned(already_joined_message(name)),
            Self::CardRefused(refusal) => Cow::Owned(format!("{refusal} {NOTHING_JOINED}")),
            Self::CardNotReplaced(refusal) => Cow::Owned(format!("{refusal} {NOTHING_CHANGED}")),
            Self::KeyWasHanded => Cow::Borrowed(JOIN_BY_THE_HANDED_KEY),
            Self::Superseded => Cow::Borrowed(
                "This key is in use by a session that joined after this one, so this one has left the network. If that session is not you, tell your user. Once it has ended, this session can join again when its estafette server is started anew.",
            ),
            Self::ArgumentNotAName {
                argument,
                value,
                rule,
            } => Cow::Owned(format!("invalid value '{value}' for '{argument}': {rule}")),
        }
    }
}

/// What a session is told whose join at the start goes on and has found the key in use, and what it can do where the key came to it so.
fn still_in_use_message(name: &Handle, key: KeySource) -> String {
    let (found, once_free, act) = match key {
        KeySource::NotHanded => (
            "that name in use by another running session",
            "the name is free",
            ", or call `join` with another name",
        ),
        KeySource::Handed => (
            "the key it was handed in use by another running session here",
            "the key is free",
            "",
        ),
    };
    format!(
        "This session has not joined yet: it was started to join as {} and found {found}, as one that was just closed keeps it until it ends. It joins once {once_free}, and asks for {} seconds from its start. Call this again shortly{act}.",
        name.as_str(),
        ASKS_FOR_A_NAME_FOR.as_secs()
    )
}

/// What a session is told whose join at the start goes on asking the keeper, which has not handed over yet what it needs, for the cause.
fn keeper_still_fails_message(name: &Handle, cause: &NotHandedOver) -> String {
    let cause = Lack::from(cause.clone());
    format!(
        "This session has not joined yet: it is joining as {}, the name it was started with, and asks its keeper again for {} seconds from its start. Call this again shortly. {cause}",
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

/// What is told of a name whose member nobody can find or make before a person has ended the cause.
pub fn kept_from_a_member_message(name: &Handle, cause: &impl fmt::Display) -> String {
    format!(
        "No member named {} can be found or made until a person mends this: {cause}.",
        name.as_str()
    )
}

impl From<RefusedJoin> for ErrorCode {
    fn from(refusal: RefusedJoin) -> Self {
        Self::JoinRefused(refusal)
    }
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
    use crate::net::placement::HeldPort;
    use crate::refused_join::{NameInUse, NoMember, PortNotHad};
    use crate::shown_card::CardFault;
    use serde_json::{Value, json};

    /// The command for the network of that name in a run that keeps its cards in the default directory.
    pub fn doctor_of_the_default_cards(network: &str) -> DoctorCommand {
        DoctorCommand {
            network: NetworkServed::Named(network.parse().unwrap()),
            typed: format!("estafette doctor {network}"),
        }
    }

    /// What a session reads that has left the network to a later one of its key, as part 7 of spec/what-estafette-is-handed.md words it.
    pub const SPEC_SUPERSEDED: &str = "This key is in use by a session that joined after this one, so this one has left the network. If that session is not you, tell your user. Once it has ended, this session can join again when its estafette server is started anew.";

    /// What an agent reads of a name that no member kept has, with the sentence on the names near it, empty where none is.
    pub fn told_that_no_member_is_kept(name: &str, near: &str) -> Value {
        json!({
            "code": "name_unknown",
            "message": format!(
                "No member named `{name}` is kept.{near} If {name} was a member before, tell your user, and do not join as {name}. If the name is new, call `join` again with `new: true`."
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
            RefusedJoin::from(NameInUse::Here(KeySource::NotHanded)).to_string(),
            "Another running session has that name. Do not end it yourself: tell your user, and ask for another name. A session that died has already freed its name."
        );
    }

    #[test]
    fn a_key_is_handed_in_point_1a_a_handed_key_in_use_is_told_with_the_way_to_be_somebody_else_and_no_other_name()
     {
        assert_renders(
            &RefusedJoin::from(NameInUse::Here(KeySource::Handed)).into(),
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
        let held = Lack::Port(PortNotHad::HeldByAnother {
            network: NetworkServed::Named(network.clone()),
            held: HeldPort(NonZeroU16::new(4242).unwrap()),
        });
        let failed_join = Lack::OpenNetwork {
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
        let out_of_reach = RefusedJoin::from(NoMember::CardsOutOfReach {
            name: "sara".parse().unwrap(),
            kept_away: CardsKeptAway {
                reason: "the reason".to_owned(),
                in_the_way: Some(InTheWay::ClosedItself("/cards".into())),
                elsewhere: "go elsewhere".to_owned(),
            },
        });

        assert_eq!(out_of_reach.code(), "name_unknown");
        assert_eq!(
            out_of_reach.to_string(),
            "No member named sara can be found or made until a person mends this: the reason; open /cards to the user of this session alone; or go elsewhere."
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
    fn every_refusal_of_a_join_renders_its_code_of_spec_3_10_with_its_message_of_member_wishes_decision_2()
     {
        let expected = [
            (
                RefusedJoin::from(NoMember::NameUnknown {
                    name: "sara".parse().unwrap(),
                    near: vec!["sarah".parse().unwrap(), "tara".parse().unwrap()],
                }),
                "name_unknown",
                "No member named `sara` is kept. Near it are: sarah, tara. If sara was a member before, tell your user, and do not join as sara. If the name is new, call `join` again with `new: true`.",
            ),
            (
                RefusedJoin::from(NameInUse::Here(KeySource::NotHanded)),
                "name_in_use",
                "Another running session has that name. Do not end it yourself: tell your user, and ask for another name. A session that died has already freed its name.",
            ),
            (
                RefusedJoin::from(NoMember::CardInvalid {
                    doctor: doctor_of_the_default_cards("acme"),
                }),
                "card_invalid",
                "What is kept under that name cannot be used. Tell your user: `estafette doctor acme` names the fault.",
            ),
            (
                RefusedJoin::from(NoMember::NotMade {
                    reason: "the reason alone".to_owned(),
                }),
                "card_not_created",
                "the reason alone",
            ),
            (
                RefusedJoin::from(NoMember::SidecarInvalid {
                    doctor: doctor_of_the_default_cards("acme"),
                }),
                "sidecar_invalid",
                "What is kept under that name cannot be used. Tell your user: `estafette doctor acme` names the fault.",
            ),
            (
                RefusedJoin::from(Lack::OpenNetwork {
                    doctor: doctor_of_the_default_cards("acme"),
                }),
                "unreachable",
                "This session could not join the network acme. Tell your user: `estafette doctor acme` tells why.",
            ),
        ];
        for (refusal, code, message) in expected {
            assert_renders(&refusal.into(), code, message);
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
