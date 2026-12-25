use crate::handle::{Handle, HandleError, LocalHandle};
use crate::net::placement::HeldPort;
use estafette_trace::CARDS_DIRECTORY_VARIABLE;
use serde::Serialize;
use serde::ser::{SerializeStruct, Serializer};
use serde_json::Value;
use std::borrow::Cow;
use std::fmt;

/// The envelope's status of a caller that holds no card.
const STATUS_UNCLAIMED: &str = "unclaimed";
/// The envelope's status of a caller that holds a card.
const STATUS_CLAIMED: &str = "claimed";
/// The sentence that opens the message of an ambiguous handle.
const AMBIGUOUS_HANDLE_MESSAGE: &str = "More than one member matches that handle. Retry shortly.";
/// The label that precedes the candidate handles in the message of an ambiguous handle.
const CANDIDATES_LABEL: &str = "Candidates:";
/// What the message of a chosen port another process holds says before it names the port.
const OWN_ENDPOINT_NOT_BOUND: &str = "This member's endpoint was not bound";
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

/// The closed list of failures a tool may report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorCode {
    NotClaimed,
    CardNotFound,
    CardsOutOfReach {
        reason: String,
    },
    CardHeld,
    CardInvalid,
    CardNotCreated {
        reason: String,
    },
    SidecarInvalid,
    UnknownHandle,
    AmbiguousHandle {
        candidates: Vec<String>,
    },
    Unreachable,
    NetworkUnopened {
        network: Handle,
    },
    OwnPortHeld {
        network: Handle,
        held: HeldPort,
    },
    Timeout,
    Refused,
    TooLarge,
    BadRequest,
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

impl ErrorCode {
    /// The stable code that names this failure on the wire and in the envelope.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::NotClaimed => "not_claimed",
            Self::CardNotFound | Self::CardsOutOfReach { .. } => "card_not_found",
            Self::CardHeld => "card_held",
            Self::CardInvalid => "card_invalid",
            Self::CardNotCreated { .. } => "card_not_created",
            Self::SidecarInvalid => "sidecar_invalid",
            Self::UnknownHandle => "unknown_handle",
            Self::AmbiguousHandle { .. } => "ambiguous_handle",
            Self::Unreachable | Self::NetworkUnopened { .. } | Self::OwnPortHeld { .. } => {
                "unreachable"
            }
            Self::Timeout => "timeout",
            Self::Refused => "refused",
            Self::TooLarge => "too_large",
            Self::BadRequest | Self::ArgumentNotAHandle { .. } => "bad_request",
        }
    }

    /// The sentence that tells the caller what the failure means.
    fn message(&self) -> Cow<'static, str> {
        match self {
            Self::NotClaimed => Cow::Borrowed("Claim a card with init first."),
            Self::CardNotFound => Cow::Borrowed(
                "No card with that name on this machine. `list_cards` shows the cards there are; to make one, call `create_card`.",
            ),
            Self::CardHeld => Cow::Borrowed(
                "Another live process on this machine holds that card. Claim a card of your own, or end the session that holds it; a holder that died has already freed it.",
            ),
            Self::CardInvalid => Cow::Borrowed("The card file did not pass validation."),
            Self::CardNotCreated { reason } => Cow::Owned(reason.clone()),
            Self::CardsOutOfReach { reason } => Cow::Owned(format!(
                "{reason}; open that directory to the user of this session, or give the cards another one through {CARDS_DIRECTORY_VARIABLE}"
            )),
            Self::SidecarInvalid => Cow::Borrowed(
                "The sidecar is absent, unreadable, has wrong permissions, or does not match the card.",
            ),
            Self::UnknownHandle => Cow::Borrowed(
                "No present member has that handle, so nothing was sent. `peers` lists who is here now.",
            ),
            Self::AmbiguousHandle { candidates } => Cow::Owned(format!(
                "{AMBIGUOUS_HANDLE_MESSAGE} {CANDIDATES_LABEL} {}.",
                candidates.join(", ")
            )),
            Self::Unreachable => Cow::Borrowed(
                "Could not connect to that member. Nothing was delivered, and nothing waits for it; send again once it is back.",
            ),
            Self::NetworkUnopened { network } => Cow::Owned(format!(
                "Could not open this machine's connection to the network {}. Run `estafette doctor {}` in a shell to see why.",
                network.as_str(),
                network.as_str()
            )),
            Self::Timeout => Cow::Borrowed(
                "The member did not acknowledge in time. It may or may not have the message.",
            ),
            Self::Refused => Cow::Borrowed(
                "The member refused the message, as it does while it stops or restarts. Nothing waits for it; send again shortly.",
            ),
            Self::TooLarge => Cow::Borrowed("The body exceeds the size limit."),
            Self::BadRequest => Cow::Borrowed("The input did not match the tool schema."),
            Self::OwnPortHeld { network, held } => Cow::Owned(format!(
                "{} {OWN_ENDPOINT_NOT_BOUND}: {held}.",
                Self::NetworkUnopened {
                    network: network.clone()
                }
                .message()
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
mod tests {
    use std::num::NonZeroU16;

    use super::*;
    use serde_json::json;

    fn render(envelope: &Envelope) -> Value {
        serde_json::to_value(envelope).unwrap()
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
            "Another live process on this machine holds that card. Claim a card of your own, or end the session that holds it; a holder that died has already freed it."
        );
    }

    #[test]
    fn member_wishes_decision_7_a_held_port_keeps_the_code_and_message_of_a_failed_init_and_adds_the_port_and_its_holder()
     {
        let network: Handle = "acme".parse().unwrap();
        let held = ErrorCode::OwnPortHeld {
            network: network.clone(),
            held: HeldPort(NonZeroU16::new(4242).unwrap()),
        };
        let failed_init = ErrorCode::NetworkUnopened { network };

        assert_eq!(held.code(), failed_init.code());
        assert_eq!(
            held.to_string(),
            format!(
                "{failed_init} This member's endpoint was not bound: another process holds UDP port 4242."
            )
        );
    }

    #[test]
    fn session_from_what_it_is_handed_decision_3_cards_out_of_reach_are_not_found_and_the_reason_is_told()
     {
        let out_of_reach = ErrorCode::CardsOutOfReach {
            reason: "the reason".to_owned(),
        };

        assert_eq!(out_of_reach.code(), ErrorCode::CardNotFound.code());
        assert_eq!(
            out_of_reach.to_string(),
            "the reason; open that directory to the user of this session, or give the cards another one through ESTAFETTE_CARDS_DIR"
        );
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
                "No card with that name on this machine. `list_cards` shows the cards there are; to make one, call `create_card`.",
            ),
            (
                ErrorCode::CardHeld,
                "card_held",
                "Another live process on this machine holds that card. Claim a card of your own, or end the session that holds it; a holder that died has already freed it.",
            ),
            (
                ErrorCode::CardInvalid,
                "card_invalid",
                "The card file did not pass validation.",
            ),
            (
                ErrorCode::CardNotCreated {
                    reason: "the reason alone".to_owned(),
                },
                "card_not_created",
                "the reason alone",
            ),
            (
                ErrorCode::SidecarInvalid,
                "sidecar_invalid",
                "The sidecar is absent, unreadable, has wrong permissions, or does not match the card.",
            ),
            (
                ErrorCode::UnknownHandle,
                "unknown_handle",
                "No present member has that handle, so nothing was sent. `peers` lists who is here now.",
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
                "Could not connect to that member. Nothing was delivered, and nothing waits for it; send again once it is back.",
            ),
            (
                ErrorCode::NetworkUnopened {
                    network: "acme".parse().unwrap(),
                },
                "unreachable",
                "Could not open this machine's connection to the network acme. Run `estafette doctor acme` in a shell to see why.",
            ),
            (
                ErrorCode::Timeout,
                "timeout",
                "The member did not acknowledge in time. It may or may not have the message.",
            ),
            (
                ErrorCode::Refused,
                "refused",
                "The member refused the message, as it does while it stops or restarts. Nothing waits for it; send again shortly.",
            ),
            (
                ErrorCode::TooLarge,
                "too_large",
                "The body exceeds the size limit.",
            ),
            (
                ErrorCode::BadRequest,
                "bad_request",
                "The input did not match the tool schema.",
            ),
            (
                ErrorCode::ArgumentNotAHandle {
                    argument: "card",
                    value: "Ana".to_owned(),
                    rule: HandleError::NotAHandle,
                },
                "bad_request",
                "invalid value 'Ana' for 'card': handle must match ^[a-z][a-z0-9-]*$, at most 32 characters",
            ),
        ];
        for (error, code, message) in expected {
            let envelope = Envelope::Failure {
                you: You::Unclaimed,
                error,
            };
            assert_eq!(
                render(&envelope)["error"],
                json!({ "code": code, "message": message })
            );
        }
    }
}
