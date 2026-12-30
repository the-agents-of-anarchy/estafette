use std::fmt;

use data_encoding::HEXLOWER;
pub use estafette_trace::INVITATION_PREFIX;

use crate::wire::{self, CodecError, EncodeError, HostAddr, Invitation, Wire};

pub const HOST_LINE_PREFIX: &str = "estafette-host-1:";

/// What to do with a text that another version of estafette printed.
pub(crate) const USE_THE_VERSION_THAT_PRINTED_IT: &str = "use the version that printed it";

/// Why an invitation or a host address line was refused, naming the only form accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InviteError {
    WrongPrefix {
        expected: &'static str,
    },
    /// The text is no whole wire structure in lowercase hexadecimal, as one cut short or damaged is not.
    CutOrDamaged,
    /// Another version of estafette printed the text.
    OfAnotherVersion,
    NoHost,
    Encode(EncodeError),
}

impl fmt::Display for InviteError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WrongPrefix { expected } => {
                write!(formatter, "the text must start with `{expected}`")
            }
            Self::NoHost => write!(formatter, "an invitation names at least one host"),
            Self::CutOrDamaged => {
                formatter.write_str("the text is cut short or damaged: copy the whole line again")
            }
            Self::OfAnotherVersion => write!(
                formatter,
                "the text is of another version of estafette: {USE_THE_VERSION_THAT_PRINTED_IT}"
            ),
            Self::Encode(source) => write!(formatter, "{source}"),
        }
    }
}

impl std::error::Error for InviteError {}

/// Renders an invitation as `estafette-invite-1:` and the lowercase hexadecimal of its postcard encoding.
///
/// # Errors
///
/// Returns [`InviteError`].
pub fn render_invitation(invitation: &Invitation) -> Result<String, InviteError> {
    ensure_one_host(invitation)?;
    render_with_prefix(INVITATION_PREFIX, invitation)
}

/// Parses an invitation string, refusing any other prefix, non-hexadecimal text, or an invitation with no host.
///
/// # Errors
///
/// Returns [`InviteError`].
pub fn parse_invitation(text: &str) -> Result<Invitation, InviteError> {
    let invitation: Invitation = parse_with_prefix(INVITATION_PREFIX, text)?;
    ensure_one_host(&invitation)?;
    Ok(invitation)
}

/// Renders a host address line as `estafette-host-1:` and the lowercase hexadecimal of its postcard encoding.
///
/// # Errors
///
/// Returns [`InviteError`].
pub fn render_host_line(host: &HostAddr) -> Result<String, InviteError> {
    render_with_prefix(HOST_LINE_PREFIX, host)
}

/// Parses a host address line, refusing any other prefix or non-hexadecimal text.
///
/// # Errors
///
/// Returns [`InviteError`].
pub fn parse_host_line(text: &str) -> Result<HostAddr, InviteError> {
    parse_with_prefix(HOST_LINE_PREFIX, text)
}

/// Refuses an invitation that names no host.
const fn ensure_one_host(invitation: &Invitation) -> Result<(), InviteError> {
    if invitation.hosts.is_empty() {
        return Err(InviteError::NoHost);
    }
    Ok(())
}

/// Renders the structure as the prefix followed by its lowercase hexadecimal wire bytes.
///
/// # Errors
/// `InviteError::Encode` when the structure cannot be written.
pub fn render_with_prefix<T: Wire>(prefix: &str, structure: &T) -> Result<String, InviteError> {
    let bytes = wire::encode(structure).map_err(InviteError::Encode)?;
    Ok(format!("{prefix}{}", HEXLOWER.encode(&bytes)))
}

/// The digits a line holds after its prefix, blanks and line ends around the line counting for nothing, none where it starts otherwise.
#[must_use]
pub fn digits_in_line<'line>(prefix: &str, line: &'line str) -> Option<&'line str> {
    line.trim().strip_prefix(prefix)
}

/// Parses the structure from the prefix followed by lowercase hexadecimal wire bytes.
pub(crate) fn parse_with_prefix<T: Wire>(
    prefix: &'static str,
    text: &str,
) -> Result<T, InviteError> {
    let hex = digits_in_line(prefix, text).ok_or(InviteError::WrongPrefix { expected: prefix })?;
    let bytes = HEXLOWER
        .decode(hex.as_bytes())
        .map_err(|_decoding| InviteError::CutOrDamaged)?;
    wire::decode(&bytes).map_err(|undecoded| match undecoded {
        CodecError::UnsupportedVersion { .. } => InviteError::OfAnotherVersion,
        CodecError::Malformed(_)
        | CodecError::TrailingBytes
        | CodecError::PastWireLimit { .. }
        | CodecError::RelayUrlTooLong { .. }
        | CodecError::AddrOverCap => InviteError::CutOrDamaged,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::NetworkSecret;
    use crate::wire::{MAX_RELAY_URL_BYTES, Version, WirePublicKey, WireRelayUrl};

    const PINNED_HOST_LINE: &str = concat!(
        "estafette-host-1:",
        "01",
        "a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1",
        "1a",
        "68747470733a2f2f72656c61792d6f6e652e6578616d706c652f",
    );
    const PINNED_HOST_HEX_OF_THE_VERSION: &str = "01";
    const PINNED_HOST_HEX_LAST_DIGIT: char = 'f';
    const PINNED_HOST_HEX_LAST_BYTE: &str = "2f";
    const RELAY_BYTES_OVER_THE_CAP: usize = MAX_RELAY_URL_BYTES + 1;
    const FIRST_HOST_ID_BYTE: u8 = 0xA1;
    const SECOND_HOST_ID_BYTE: u8 = 0xB2;
    const SECRET_BYTE: u8 = 0x5C;
    const OWNER_BYTE: u8 = 0x0F;
    const FIRST_RELAY: &str = "https://relay-one.example/";
    const SECOND_RELAY: &str = "https://relay-two.example.net/";
    const NETWORK_NAME: &str = "home-lab";
    const COPY_AGAIN: &str = "the text is cut short or damaged: copy the whole line again";

    fn host(id_byte: u8, relay: &str) -> HostAddr {
        HostAddr {
            v: Version::CURRENT,
            id: WirePublicKey::from_bytes([id_byte; 32]),
            relay: WireRelayUrl::try_from(relay.to_owned()).unwrap(),
        }
    }

    fn two_host_invitation() -> Invitation {
        Invitation {
            v: Version::CURRENT,
            network: NETWORK_NAME.to_owned(),
            secret: NetworkSecret::from_bytes([SECRET_BYTE; 32]),
            owner: WirePublicKey::from_bytes([OWNER_BYTE; 32]),
            hosts: vec![
                host(FIRST_HOST_ID_BYTE, FIRST_RELAY),
                host(SECOND_HOST_ID_BYTE, SECOND_RELAY),
            ],
        }
    }

    fn host_line_of_hex(hex: &str) -> String {
        format!("{HOST_LINE_PREFIX}{hex}")
    }

    fn pinned_host_hex() -> &'static str {
        PINNED_HOST_LINE.strip_prefix(HOST_LINE_PREFIX).unwrap()
    }

    fn relay_length_varint(bytes: usize) -> String {
        HEXLOWER.encode(&postcard::to_allocvec(&bytes).unwrap())
    }

    #[test]
    fn spec_3_13_an_invitation_parses_back_to_the_invitation_rendered() {
        let invitation = two_host_invitation();

        let text = render_invitation(&invitation).unwrap();

        assert_eq!(parse_invitation(&text), Ok(invitation));
    }

    #[test]
    fn spec_3_13_a_host_line_is_the_prefix_and_lowercase_hex_of_the_postcard_host_addr() {
        let first_host = host(FIRST_HOST_ID_BYTE, FIRST_RELAY);

        let line = render_host_line(&first_host).unwrap();

        assert_eq!(line, PINNED_HOST_LINE);
        assert_eq!(parse_host_line(&line), Ok(first_host));
    }

    #[test]
    fn spec_3_13_a_string_with_the_other_kinds_prefix_is_refused_naming_the_prefix_accepted() {
        let invitation_text = render_invitation(&two_host_invitation()).unwrap();
        let host_line = render_host_line(&host(FIRST_HOST_ID_BYTE, FIRST_RELAY)).unwrap();

        let host_line_error = parse_host_line(&invitation_text).unwrap_err();
        let invitation_error = parse_invitation(&host_line).unwrap_err();

        assert_eq!(
            host_line_error,
            InviteError::WrongPrefix {
                expected: HOST_LINE_PREFIX
            }
        );
        assert!(invitation_error.to_string().contains(INVITATION_PREFIX));
        assert!(host_line_error.to_string().contains(HOST_LINE_PREFIX));
    }

    #[test]
    fn spec_3_13_an_invitation_with_no_host_is_refused_in_both_directions() {
        let hostless = Invitation {
            hosts: Vec::new(),
            ..two_host_invitation()
        };
        let hostless_text = format!(
            "{INVITATION_PREFIX}{}",
            HEXLOWER.encode(&wire::encode(&hostless).unwrap())
        );

        assert_eq!(render_invitation(&hostless), Err(InviteError::NoHost));
        assert_eq!(parse_invitation(&hostless_text), Err(InviteError::NoHost));
    }

    #[test]
    fn spec_3_13_a_host_line_with_truncated_hex_is_refused() {
        let hex = pinned_host_hex();
        let cut_in_a_byte = host_line_of_hex(hex.strip_suffix(PINNED_HOST_HEX_LAST_DIGIT).unwrap());
        let cut_between_bytes =
            host_line_of_hex(hex.strip_suffix(PINNED_HOST_HEX_LAST_BYTE).unwrap());

        assert_eq!(
            parse_host_line(&cut_in_a_byte),
            Err(InviteError::CutOrDamaged)
        );
        assert_eq!(
            parse_host_line(&cut_between_bytes),
            Err(InviteError::CutOrDamaged)
        );
    }

    #[test]
    fn a_line_cut_at_any_digit_says_to_copy_the_whole_line_again() {
        let invitation = render_invitation(&two_host_invitation()).unwrap();
        for cut in INVITATION_PREFIX.len()..invitation.len() {
            let refusal = parse_invitation(invitation.split_at(cut).0).unwrap_err();
            assert_eq!(refusal.to_string(), COPY_AGAIN, "cut at {cut}");
        }
        for cut in HOST_LINE_PREFIX.len()..PINNED_HOST_LINE.len() {
            let refusal = parse_host_line(PINNED_HOST_LINE.split_at(cut).0).unwrap_err();
            assert_eq!(refusal.to_string(), COPY_AGAIN, "cut at {cut}");
        }
    }

    #[test]
    fn spec_3_13_a_blank_or_a_line_end_inside_a_line_is_refused() {
        let hex = pinned_host_hex();
        let (first_half, second_half) = hex.split_at(hex.len() / 2);
        for inside in [" ", "\t", "\n", "\r\n"] {
            for broken in [
                format!("{inside}{hex}"),
                format!("{first_half}{inside}{second_half}"),
            ] {
                assert_eq!(
                    parse_host_line(&host_line_of_hex(&broken)),
                    Err(InviteError::CutOrDamaged),
                    "{broken:?}"
                );
            }
        }
    }

    #[test]
    fn spec_3_13_hex_must_be_lowercase_digits_only() {
        let hex = pinned_host_hex();
        let uppercase = host_line_of_hex(&hex.to_uppercase());
        let with_a_stray_letter = host_line_of_hex(&hex.replacen("01", "0g", 1));

        assert_eq!(parse_host_line(&uppercase), Err(InviteError::CutOrDamaged));
        assert_eq!(
            parse_host_line(&with_a_stray_letter),
            Err(InviteError::CutOrDamaged)
        );
    }

    #[test]
    fn spec_3_13_a_host_line_with_bytes_after_the_structure_is_refused() {
        let with_a_trailing_byte = host_line_of_hex(&format!("{}00", pinned_host_hex()));

        assert_eq!(
            parse_host_line(&with_a_trailing_byte),
            Err(InviteError::CutOrDamaged)
        );
    }

    #[test]
    fn spec_3_13_a_host_line_whose_relay_url_is_past_128_bytes_is_refused_as_damaged() {
        let version_and_id = format!("01{}", "a1".repeat(32));
        let long_relay = "61".repeat(RELAY_BYTES_OVER_THE_CAP);
        let relay_length = relay_length_varint(RELAY_BYTES_OVER_THE_CAP);
        let line = host_line_of_hex(&format!("{version_and_id}{relay_length}{long_relay}"));

        assert_eq!(parse_host_line(&line).unwrap_err().to_string(), COPY_AGAIN);
    }

    #[test]
    fn a_line_of_any_other_version_says_to_use_the_version_that_printed_it() {
        let after_the_version = pinned_host_hex()
            .strip_prefix(PINNED_HOST_HEX_OF_THE_VERSION)
            .unwrap();

        for version in 0..=u8::MAX {
            let line = host_line_of_hex(&format!("{version:02x}{after_the_version}"));
            let refusal = parse_host_line(&line).map_err(|refused| refused.to_string());

            if line == PINNED_HOST_LINE {
                assert_eq!(refusal, Ok(host(FIRST_HOST_ID_BYTE, FIRST_RELAY)));
            } else {
                assert_eq!(
                    refusal.unwrap_err(),
                    "the text is of another version of estafette: use the version that printed it",
                    "version {version}"
                );
            }
        }
    }
}
