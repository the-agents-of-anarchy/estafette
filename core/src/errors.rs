use crate::card::PUBLIC_MAX_BYTES;
use crate::dirs::{Directories, FileTextReader, InTheWay};
use crate::handle::{Handle, HandleError, LocalHandle};
use crate::net::placement::HeldPort;
use crate::node::PORT_LET_GO_WITHIN;
use crate::wire::MESSAGE_BODY_LIMIT_BYTES;
use serde::Serialize;
use serde::ser::{SerializeStruct, Serializer};
use serde_json::Value;
use std::borrow::Cow;
use std::fmt;
use std::io;
use std::path::Path;

/// The envelope's status of a caller that holds no card.
const STATUS_UNCLAIMED: &str = "unclaimed";
/// The envelope's status of a caller that holds a card.
const STATUS_CLAIMED: &str = "claimed";
/// The sentence that opens the message of an ambiguous handle.
const AMBIGUOUS_HANDLE_MESSAGE: &str = "More than one member matches that handle. Retry shortly.";
/// What a sender without an answer knows of its message, and what to do.
const MAY_HAVE_THE_MESSAGE: &str = "It may or may not have the message, and nothing waits for it. Once `peers` shows it as `online`, ask whether it came, or send again and say that it may be a repeat.";
/// The label that precedes the candidate handles in the message of an ambiguous handle.
const CANDIDATES_LABEL: &str = "Candidates:";
/// The name the envelope serializes under.
const ENVELOPE_NAME: &str = "Envelope";
/// The envelope key that says whether the call succeeded.
const OK_KEY: &str = "ok";
/// The envelope key that holds who the caller is.
const YOU_KEY: &str = "you";
/// The envelope key that holds a success's result.
const RESULT_KEY: &str = "result";
/// The envelope key that holds a failure's error.
const ERROR_KEY: &str = "error";
/// The number of keys an envelope serializes.
const ENVELOPE_FIELD_COUNT: usize = 3;

/// Who the caller is as the server knows it: nobody yet, or a claimed card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum You {
    Unclaimed,
    Claimed { card: Handle, handle: LocalHandle },
}

/// What every tool answers with, success or failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Envelope {
    Success { you: You, result: Value },
    Failure { you: You, error: ErrorCode },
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
    NotClaimed,
    CardNotFound,
    CardsOutOfReach(CardsKeptAway),
    CardHeld,
    CardInvalid {
        doctor: DoctorCommand,
    },
    CardNotCreated {
        reason: String,
    },
    SidecarInvalid {
        doctor: DoctorCommand,
    },
    UnknownHandle,
    /// The handle is not listed, as none is in a session that has met no member while no host answers.
    NoHostAnswers(NoHostAnswers),
    AmbiguousHandle {
        candidates: Vec<String>,
    },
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
    Timeout,
    Refused,
    /// This session is stopping, so it does nothing more and claims no card.
    SessionEnding,
    TooLarge,
    BadRequest,
    AlreadyJoined,
    DescriptionTooLong,
    ArgumentNotAHandle {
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

/// The envelope's rendering of who the caller is.
#[derive(Serialize)]
struct YouView<'a> {
    card: Option<&'a str>,
    handle: Option<&'a str>,
    status: &'static str,
}

/// The envelope's rendering of a failure as its code and message.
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
    pub(crate) fn of(network: &Handle, directories: &Directories) -> Self {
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
    /// The stable code that names this failure on the wire and in the envelope.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::NotClaimed => "not_claimed",
            Self::CardNotFound | Self::CardsOutOfReach(_) => "card_not_found",
            Self::CardHeld => "card_held",
            Self::CardInvalid { .. } => "card_invalid",
            Self::CardNotCreated { .. } => "card_not_created",
            Self::SidecarInvalid { .. } => "sidecar_invalid",
            Self::UnknownHandle | Self::NoHostAnswers(_) => "unknown_handle",
            Self::AmbiguousHandle { .. } => "ambiguous_handle",
            Self::Unreachable
            | Self::AnswerLost
            | Self::NetworkUnopened { .. }
            | Self::OwnPortHeld { .. } => "unreachable",
            Self::Timeout => "timeout",
            Self::Refused | Self::SessionEnding | Self::AnswerUnreadable => "refused",
            Self::TooLarge => "too_large",
            Self::BadRequest
            | Self::AlreadyJoined
            | Self::DescriptionTooLong
            | Self::ArgumentNotAHandle { .. } => "bad_request",
        }
    }

    /// The sentence that tells the caller what the failure means.
    fn message(&self) -> Cow<'static, str> {
        match self {
            Self::NotClaimed => Cow::Borrowed("Claim a card with init first."),
            Self::CardNotFound => Cow::Borrowed(
                "No card with that name here. `list_cards` shows the cards there are; to make one, call `create_card`.",
            ),
            Self::CardHeld => Cow::Borrowed(
                "Another running session holds that card. Do not end it yourself: tell your user, and ask for another name. A session that died has already freed its card.",
            ),
            Self::CardInvalid { doctor } => Cow::Owned(format!(
                "A card's file here cannot be read, is damaged, or is for another network. {doctor} in a shell names it."
            )),
            Self::CardNotCreated { reason } => Cow::Owned(reason.clone()),
            Self::CardsOutOfReach(kept_away) => Cow::Owned(kept_away.to_string()),
            Self::SidecarInvalid { doctor } => Cow::Owned(format!(
                "This card's key file is missing or cannot be used. {doctor} in a shell names the file and the fault."
            )),
            Self::UnknownHandle => Cow::Borrowed(
                "No present member has that handle, so nothing was sent. `peers` shows who is `online` now.",
            ),
            Self::NoHostAnswers(no_host_answers) => {
                Cow::Owned(format!("Nothing was sent: {no_host_answers}."))
            }
            Self::AmbiguousHandle { candidates } => Cow::Owned(format!(
                "{AMBIGUOUS_HANDLE_MESSAGE} {CANDIDATES_LABEL} {}.",
                candidates.join(", ")
            )),
            Self::Unreachable => Cow::Borrowed(
                "Could not reach that member, so it does not have the message, and nothing waits for it. Send again once `peers` shows it as `online`.",
            ),
            Self::AnswerLost => Cow::Owned(format!(
                "The connection to that member ended before it answered. {MAY_HAVE_THE_MESSAGE}"
            )),
            Self::NetworkUnopened { doctor } => Cow::Owned(format!(
                "This session could not join the network {}. {doctor} in a shell tells why (the installer puts it at `~/.local/bin/estafette`).",
                doctor.network().as_str()
            )),
            Self::Timeout => Cow::Owned(format!(
                "The member did not acknowledge in time. {MAY_HAVE_THE_MESSAGE}"
            )),
            Self::AnswerUnreadable => Cow::Owned(format!(
                "That member's answer could not be read. {MAY_HAVE_THE_MESSAGE}"
            )),
            Self::Refused => Cow::Borrowed(
                "The member refused the message, as it does while it stops or restarts. Nothing waits for it; send again shortly.",
            ),
            Self::SessionEnding => Cow::Borrowed(
                "This session is ending, so nothing was done. Once the server is started again, a new session joins by `init` with the same card.",
            ),
            Self::TooLarge => Cow::Owned(format!(
                "The message is over the limit of {MESSAGE_BODY_LIMIT_BYTES} bytes. Send it in parts."
            )),
            Self::BadRequest => Cow::Borrowed("The input did not match the tool schema."),
            Self::AlreadyJoined => Cow::Borrowed(
                "This session has already joined, as the handle in `you`. Go on with `peers`, `send` and `inbox`.",
            ),
            Self::DescriptionTooLong => Cow::Owned(format!(
                "The description is too long: with the card's other public fields, written as JSON, it may take {PUBLIC_MAX_BYTES} bytes."
            )),
            Self::OwnPortHeld { network, held } => Cow::Owned(format!(
                "This session did not join the network {}: {held}. If your own session on it just ended, call `init` again in {} seconds. Else do not end that process yourself: tell your user, who can end it or start this server with another `--udp-port`.",
                network.as_str(),
                PORT_LET_GO_WITHIN.as_secs()
            )),
            Self::ArgumentNotAHandle {
                argument,
                value,
                rule,
            } => Cow::Owned(format!("invalid value '{value}' for '{argument}': {rule}")),
        }
    }
}

impl Serialize for You {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let view = match self {
            Self::Unclaimed => YouView {
                card: None,
                handle: None,
                status: STATUS_UNCLAIMED,
            },
            Self::Claimed { card, handle } => YouView {
                card: Some(card.as_str()),
                handle: Some(handle.as_str()),
                status: STATUS_CLAIMED,
            },
        };
        view.serialize(serializer)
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

impl Serialize for Envelope {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut envelope = serializer.serialize_struct(ENVELOPE_NAME, ENVELOPE_FIELD_COUNT)?;
        match self {
            Self::Success { you, result } => {
                envelope.serialize_field(OK_KEY, &true)?;
                envelope.serialize_field(YOU_KEY, you)?;
                envelope.serialize_field(RESULT_KEY, result)?;
            }
            Self::Failure { you, error } => {
                envelope.serialize_field(OK_KEY, &false)?;
                envelope.serialize_field(YOU_KEY, you)?;
                envelope.serialize_field(ERROR_KEY, error)?;
            }
        }
        envelope.end()
    }
}

#[cfg(test)]
pub mod tests {
    use std::num::NonZeroU16;

    use super::*;
    use serde_json::json;

    /// The command for the network of that name in a run that keeps its cards in the default directory.
    pub fn doctor_of_the_default_cards(network: &str) -> DoctorCommand {
        DoctorCommand {
            network: network.parse().unwrap(),
            cards_directory_option: String::new(),
        }
    }

    fn render(envelope: &Envelope) -> Value {
        serde_json::to_value(envelope).unwrap()
    }

    /// Asserts the code and the message the envelope of a failed call gives the error.
    fn assert_renders(error: ErrorCode, code: &str, message: &str) {
        let envelope = Envelope::Failure {
            you: You::Unclaimed,
            error,
        };
        assert_eq!(
            render(&envelope)["error"],
            json!({ "code": code, "message": message })
        );
    }

    #[test]
    fn success_envelope_matches_spec_3_10_example() {
        let envelope = Envelope::Success {
            you: You::Claimed {
                card: "ana".parse().unwrap(),
                handle: "ana-2".parse().unwrap(),
            },
            result: json!({ "handle": "ana-2", "inbox_path": "/x/inbox.sock" }),
        };
        assert_eq!(
            render(&envelope),
            json!({
                "ok": true,
                "you": { "card": "ana", "handle": "ana-2", "status": "claimed" },
                "result": { "handle": "ana-2", "inbox_path": "/x/inbox.sock" }
            })
        );
    }

    #[test]
    fn success_envelope_before_init_keeps_the_unclaimed_you_of_spec_3_10() {
        let envelope = Envelope::Success {
            you: You::Unclaimed,
            result: json!({ "cards": [] }),
        };
        assert_eq!(
            render(&envelope),
            json!({
                "ok": true,
                "you": { "card": null, "handle": null, "status": "unclaimed" },
                "result": { "cards": [] }
            })
        );
    }

    #[test]
    fn failure_envelope_matches_spec_3_10_example() {
        let envelope = Envelope::Failure {
            you: You::Unclaimed,
            error: ErrorCode::NotClaimed,
        };
        assert_eq!(
            render(&envelope),
            json!({
                "ok": false,
                "you": { "card": null, "handle": null, "status": "unclaimed" },
                "error": { "code": "not_claimed", "message": "Claim a card with init first." }
            })
        );
    }

    #[test]
    fn failure_envelope_keeps_a_claimed_you_for_an_unknown_tool_of_spec_3_10() {
        let envelope = Envelope::Failure {
            you: You::Claimed {
                card: "ana".parse().unwrap(),
                handle: "ana-2".parse().unwrap(),
            },
            error: ErrorCode::BadRequest,
        };
        assert_eq!(
            render(&envelope),
            json!({
                "ok": false,
                "you": { "card": "ana", "handle": "ana-2", "status": "claimed" },
                "error": { "code": "bad_request", "message": "The input did not match the tool schema." }
            })
        );
    }

    #[test]
    fn an_error_prints_its_message_alone_for_the_operator() {
        assert_eq!(
            ErrorCode::CardHeld.to_string(),
            "Another running session holds that card. Do not end it yourself: tell your user, and ask for another name. A session that died has already freed its card."
        );
    }

    #[test]
    fn member_wishes_decision_7_a_held_port_keeps_the_code_of_a_failed_init_and_names_the_port_and_both_ways_out()
     {
        let network: Handle = "acme".parse().unwrap();
        let held = ErrorCode::OwnPortHeld {
            network: network.clone(),
            held: HeldPort(NonZeroU16::new(4242).unwrap()),
        };
        let failed_init = ErrorCode::NetworkUnopened {
            doctor: doctor_of_the_default_cards(network.as_str()),
        };

        assert_eq!(held.code(), failed_init.code());
        assert_eq!(
            held.to_string(),
            "This session did not join the network acme: another process holds UDP port 4242. If your own session on it just ended, call `init` again in 10 seconds. Else do not end that process yourself: tell your user, who can end it or start this server with another `--udp-port`."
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

        assert_eq!(out_of_reach.code(), ErrorCode::CardNotFound.code());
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
                ErrorCode::NotClaimed,
                "not_claimed",
                "Claim a card with init first.",
            ),
            (
                ErrorCode::CardNotFound,
                "card_not_found",
                "No card with that name here. `list_cards` shows the cards there are; to make one, call `create_card`.",
            ),
            (
                ErrorCode::CardHeld,
                "card_held",
                "Another running session holds that card. Do not end it yourself: tell your user, and ask for another name. A session that died has already freed its card.",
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
                ErrorCode::UnknownHandle,
                "unknown_handle",
                "No present member has that handle, so nothing was sent. `peers` shows who is `online` now.",
            ),
            (
                ErrorCode::AmbiguousHandle {
                    candidates: vec!["ana-2".to_owned(), "bob-7".to_owned()],
                },
                "ambiguous_handle",
                "More than one member matches that handle. Retry shortly. Candidates: ana-2, bob-7.",
            ),
            (
                ErrorCode::Unreachable,
                "unreachable",
                "Could not reach that member, so it does not have the message, and nothing waits for it. Send again once `peers` shows it as `online`.",
            ),
            (
                ErrorCode::AnswerLost,
                "unreachable",
                "The connection to that member ended before it answered. It may or may not have the message, and nothing waits for it. Once `peers` shows it as `online`, ask whether it came, or send again and say that it may be a repeat.",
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
                "The member did not acknowledge in time. It may or may not have the message, and nothing waits for it. Once `peers` shows it as `online`, ask whether it came, or send again and say that it may be a repeat.",
            ),
            (
                ErrorCode::Refused,
                "refused",
                "The member refused the message, as it does while it stops or restarts. Nothing waits for it; send again shortly.",
            ),
            (
                ErrorCode::SessionEnding,
                "refused",
                "This session is ending, so nothing was done. Once the server is started again, a new session joins by `init` with the same card.",
            ),
            (
                ErrorCode::AnswerUnreadable,
                "refused",
                "That member's answer could not be read. It may or may not have the message, and nothing waits for it. Once `peers` shows it as `online`, ask whether it came, or send again and say that it may be a repeat.",
            ),
            (
                ErrorCode::TooLarge,
                "too_large",
                "The message is over the limit of 1048576 bytes. Send it in parts.",
            ),
        ];
        for (error, code, message) in expected {
            assert_renders(error, code, message);
        }
    }

    #[test]
    fn told_at_a_refusal_decision_13_a_handle_unlisted_since_no_host_answers_keeps_its_code_and_is_told_of_the_host()
     {
        assert_renders(
            ErrorCode::NoHostAnswers(NoHostAnswers {
                doctor: doctor_of_the_default_cards("acme"),
            }),
            ErrorCode::UnknownHandle.code(),
            "Nothing was sent: no host of this network answers this session, and this session has met no member since its start. It goes on trying by itself and sees the others once a host answers; `estafette doctor acme` in a shell tells more.",
        );
    }

    #[test]
    fn every_refusal_of_an_input_is_bad_request_and_tells_what_is_wrong_with_it() {
        let expected = [
            (
                ErrorCode::BadRequest,
                "The input did not match the tool schema.",
            ),
            (
                ErrorCode::AlreadyJoined,
                "This session has already joined, as the handle in `you`. Go on with `peers`, `send` and `inbox`.",
            ),
            (
                ErrorCode::DescriptionTooLong,
                "The description is too long: with the card's other public fields, written as JSON, it may take 3072 bytes.",
            ),
            (
                ErrorCode::ArgumentNotAHandle {
                    argument: "card",
                    value: "Ana".to_owned(),
                    rule: HandleError::NotAHandle,
                },
                "invalid value 'Ana' for 'card': a name starts with a lowercase letter and holds only lowercase letters, digits and hyphens, at most 32 characters",
            ),
        ];
        for (error, message) in expected {
            assert_renders(error, "bad_request", message);
        }
    }
}
