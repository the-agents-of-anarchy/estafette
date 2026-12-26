//! Every environment variable that estafette or its bridge reads, or has a library read, with what it holds, and the refusal of a line with a secret in it where another thing belongs.

use std::ffi::OsString;
use std::fmt;

pub const HOME_VARIABLE: &str = "HOME";
pub const CONFIG_HOME_VARIABLE: &str = "XDG_CONFIG_HOME";
pub const DATA_HOME_VARIABLE: &str = "XDG_DATA_HOME";
pub const RUNTIME_DIRECTORY_VARIABLE: &str = "XDG_RUNTIME_DIR";
pub const TEMPORARY_DIRECTORY_VARIABLE: &str = "TMPDIR";
pub const CARDS_DIRECTORY_VARIABLE: &str = "ESTAFETTE_CARDS_DIR";
/// The variable that hands a command the invitation of the network it serves or prepares a host for.
pub const INVITATION_VARIABLE: &str = "ESTAFETTE_INVITATION";
/// The variable that stands for the owner key's file where none stands.
pub const OWNER_KEY_VARIABLE: &str = "ESTAFETTE_OWNER_KEY";
/// The variable a new host takes its setup line from.
pub const HOST_SETUP_VARIABLE: &str = "ESTAFETTE_HOST_SETUP";
pub const CLAUDE_CONFIG_DIRECTORY_VARIABLE: &str = "CLAUDE_CONFIG_DIR";
pub const MESSAGING_SOCKET_VARIABLE: &str = "CLAUDE_CODE_MESSAGING_SOCKET";
pub const MESSAGING_TOKEN_VARIABLE: &str = "CLAUDE_CODE_MESSAGING_TOKEN";
/// The variables that name the web proxy, the first that names one of the web proxy scheme deciding.
pub const WEB_PROXY_VARIABLES: [&str; 4] = ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"];
/// The variables that name the hosts reached without the web proxy, those of both counting.
pub const EXEMPT_HOSTS_VARIABLES: [&str; 2] = ["NO_PROXY", "no_proxy"];
/// The variables that name the system's certificate authorities, read by the library that loads them.
const CERTIFICATE_AUTHORITIES_VARIABLES: [&str; 2] = ["SSL_CERT_FILE", "SSL_CERT_DIR"];

/// The text an invitation starts with.
pub const INVITATION_PREFIX: &str = "estafette-invite-1:";
/// The text an owner key's line starts with.
pub const OWNER_LINE_PREFIX: &str = "estafette-owner-1:";
/// The text a setup line starts with.
pub const SETUP_LINE_PREFIX: &str = "estafette-host-setup-1:";
/// What each line that hands a secret over starts with.
const SECRET_LINE_PREFIXES: [&str; 3] = [INVITATION_PREFIX, OWNER_LINE_PREFIX, SETUP_LINE_PREFIX];
/// What stands between a line's version and its digits.
const VERSION_END: char = ':';

/// What an environment variable holds when nothing is amiss.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VariableContent {
    /// Something a path is built from, which messages name.
    Path,
    /// The token of the harness's session.
    SessionToken,
    /// A line with a secret in it, handed over on purpose.
    SecretLine,
    /// A web proxy or the hosts reached without one, which may hold a password and are never told.
    WebProxy,
}

/// Every environment variable that is read, with what it holds.
pub const VARIABLES: [(&str, VariableContent); 20] = [
    (HOME_VARIABLE, VariableContent::Path),
    (CONFIG_HOME_VARIABLE, VariableContent::Path),
    (DATA_HOME_VARIABLE, VariableContent::Path),
    (RUNTIME_DIRECTORY_VARIABLE, VariableContent::Path),
    (TEMPORARY_DIRECTORY_VARIABLE, VariableContent::Path),
    (CARDS_DIRECTORY_VARIABLE, VariableContent::Path),
    (CERTIFICATE_AUTHORITIES_VARIABLES[0], VariableContent::Path),
    (CERTIFICATE_AUTHORITIES_VARIABLES[1], VariableContent::Path),
    (CLAUDE_CONFIG_DIRECTORY_VARIABLE, VariableContent::Path),
    (MESSAGING_SOCKET_VARIABLE, VariableContent::Path),
    (MESSAGING_TOKEN_VARIABLE, VariableContent::SessionToken),
    (INVITATION_VARIABLE, VariableContent::SecretLine),
    (OWNER_KEY_VARIABLE, VariableContent::SecretLine),
    (HOST_SETUP_VARIABLE, VariableContent::SecretLine),
    (WEB_PROXY_VARIABLES[0], VariableContent::WebProxy),
    (WEB_PROXY_VARIABLES[1], VariableContent::WebProxy),
    (WEB_PROXY_VARIABLES[2], VariableContent::WebProxy),
    (WEB_PROXY_VARIABLES[3], VariableContent::WebProxy),
    (EXEMPT_HOSTS_VARIABLES[0], VariableContent::WebProxy),
    (EXEMPT_HOSTS_VARIABLES[1], VariableContent::WebProxy),
];

/// Reads a variable of this process, none for one that `VARIABLES` lacks, so that no variable is read without being listed there.
#[must_use]
pub fn process_variable(name: &str) -> Option<OsString> {
    VARIABLES
        .iter()
        .any(|(listed, _content)| *listed == name)
        .then(|| std::env::var_os(name))
        .flatten()
}

/// A line with a secret in it stands where another thing belongs, told by its place alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MisplacedSecretLine {
    place: &'static str,
    belongs: &'static str,
}

impl fmt::Display for MisplacedSecretLine {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{} holds an invitation, a setup line or an owner key line where {} belongs, so it is not shown and nothing was done; take the line out, and hand it over through {INVITATION_VARIABLE}, {HOST_SETUP_VARIABLE} or {OWNER_KEY_VARIABLE}",
            self.place, self.belongs
        )
    }
}

impl std::error::Error for MisplacedSecretLine {}

/// Refuses a path that holds the start of a line with a secret in it.
///
/// # Errors
///
/// Returns the place the path was given at.
pub fn require_path_without_a_secret_line(
    place: &'static str,
    path: &str,
) -> Result<(), MisplacedSecretLine> {
    if holds_a_secret_line(path) {
        return Err(MisplacedSecretLine {
            place,
            belongs: "a path",
        });
    }
    Ok(())
}

/// Refuses an environment where a line with a secret in it stands in a listed variable that takes another thing; a web proxy's variables have a rule of their own.
///
/// # Errors
///
/// Returns the first such variable.
pub fn require_no_misplaced_secret_line(
    environment: impl Fn(&str) -> Option<OsString>,
) -> Result<(), MisplacedSecretLine> {
    VARIABLES.into_iter().try_for_each(|(place, content)| {
        let Some(value) = environment(place) else {
            return Ok(());
        };
        let value = value.to_string_lossy();
        match content {
            VariableContent::Path => require_path_without_a_secret_line(place, &value),
            VariableContent::SessionToken if holds_a_secret_line(&value) => {
                Err(MisplacedSecretLine {
                    place,
                    belongs: "the session's token",
                })
            }
            VariableContent::SessionToken
            | VariableContent::SecretLine
            | VariableContent::WebProxy => Ok(()),
        }
    })
}

/// Whether the text holds the start of a line that hands a secret over, of any version and in any case.
fn holds_a_secret_line(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    SECRET_LINE_PREFIXES.into_iter().any(|prefix| {
        text.split(without_its_version(prefix))
            .skip(1)
            .filter_map(|after_kind| after_kind.split_once(VERSION_END))
            .any(|(version, digits)| {
                !version.is_empty()
                    && version.bytes().all(|byte| byte.is_ascii_digit())
                    && digits
                        .trim_start()
                        .starts_with(|character: char| character.is_ascii_hexdigit())
            })
    })
}

/// The part of a line's prefix that stands before its version.
fn without_its_version(prefix: &str) -> &str {
    prefix
        .trim_end_matches(VERSION_END)
        .trim_end_matches(|character: char| character.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_from_what_it_is_handed_decision_6_a_variable_left_out_of_the_list_is_never_read() {
        let unlisted = "PATH";
        assert!(std::env::var_os(unlisted).is_some());

        assert_eq!(process_variable(unlisted), None);
        assert_eq!(
            process_variable(HOME_VARIABLE),
            std::env::var_os(HOME_VARIABLE)
        );
    }

    #[test]
    fn session_from_what_it_is_handed_decision_6_each_line_that_hands_a_secret_over_is_refused_by_the_prefix_it_is_written_with()
     {
        for prefix in [INVITATION_PREFIX, OWNER_LINE_PREFIX, SETUP_LINE_PREFIX] {
            for version in ["1", "2", "10"] {
                let line = prefix.replace('1', version);

                assert!(
                    require_path_without_a_secret_line("HOME", &format!("/srv/{line}0a")).is_err(),
                    "{line}"
                );
                assert_eq!(
                    require_path_without_a_secret_line("HOME", &format!("/srv/{line}/cards")),
                    Ok(()),
                    "{line}"
                );
            }
        }
    }
}
