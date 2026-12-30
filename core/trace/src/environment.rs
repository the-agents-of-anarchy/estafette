//! Every environment variable that estafette, its bridge and its keeper ask for themselves, the two by which a library of theirs finds certificate authorities and the one by which another finds the time zone, with what each holds, and the refusal of a line with a secret in it where another thing belongs.

use std::ffi::OsString;
use std::fmt;

/// Declares the environment variables from one list, so that a variable the list lacks has no value to be read by.
macro_rules! listed_variables {
    ($($variable:ident = $name:literal holds $content:ident,)+) => {
        /// An environment variable of the one list, the only thing the environment is asked for.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Variable {
            $($variable),+
        }

        /// Every variable of the list.
        pub const VARIABLES: [Variable; [$(Variable::$variable),+].len()] = [$(Variable::$variable),+];

        impl Variable {
            /// The name the variable has in the environment.
            #[must_use]
            pub const fn name(self) -> &'static str {
                match self {
                    $(Self::$variable => $name),+
                }
            }

            /// What the variable holds when nothing is amiss.
            const fn content(self) -> VariableContent {
                match self {
                    $(Self::$variable => VariableContent::$content),+
                }
            }
        }
    };
}

listed_variables! {
    Home = "HOME" holds Path,
    ConfigHome = "XDG_CONFIG_HOME" holds Path,
    DataHome = "XDG_DATA_HOME" holds Path,
    RuntimeDirectory = "XDG_RUNTIME_DIR" holds Path,
    TemporaryDirectory = "TMPDIR" holds Path,
    CardsDirectory = "ESTAFETTE_CARDS_DIR" holds Path,
    CertificateAuthoritiesFile = "SSL_CERT_FILE" holds Path,
    CertificateAuthoritiesDirectories = "SSL_CERT_DIR" holds Path,
    TimeZone = "TZ" holds Path,
    SearchPath = "PATH" holds Path,
    ClaudeConfigDirectory = "CLAUDE_CONFIG_DIR" holds Path,
    InsideClaudeCode = "CLAUDECODE" holds Path,
    MessagingSocket = "CLAUDE_CODE_MESSAGING_SOCKET" holds Path,
    MessagingToken = "CLAUDE_CODE_MESSAGING_TOKEN" holds SessionToken,
    Network = "ESTAFETTE_NETWORK" holds NetworkName,
    Invitation = "ESTAFETTE_INVITATION" holds SecretLine,
    MemberKey = "ESTAFETTE_KEY" holds MemberKey,
    SessionMark = "ESTAFETTE_SESSION" holds SessionMark,
    OwnerKey = "ESTAFETTE_OWNER_KEY" holds SecretLine,
    HostSetup = "ESTAFETTE_HOST_SETUP" holds SecretLine,
    HttpsProxy = "HTTPS_PROXY" holds WebProxy,
    HttpsProxyInLowercase = "https_proxy" holds WebProxy,
    AllProxy = "ALL_PROXY" holds WebProxy,
    AllProxyInLowercase = "all_proxy" holds WebProxy,
    NoProxy = "NO_PROXY" holds WebProxy,
    NoProxyInLowercase = "no_proxy" holds WebProxy,
}

impl fmt::Display for Variable {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

pub const HOME_VARIABLE: Variable = Variable::Home;
pub const CONFIG_HOME_VARIABLE: Variable = Variable::ConfigHome;
pub const DATA_HOME_VARIABLE: Variable = Variable::DataHome;
pub const RUNTIME_DIRECTORY_VARIABLE: Variable = Variable::RuntimeDirectory;
pub const TEMPORARY_DIRECTORY_VARIABLE: Variable = Variable::TemporaryDirectory;
pub const CARDS_DIRECTORY_VARIABLE: Variable = Variable::CardsDirectory;
/// The variable that hands a command the invitation of the network it serves or prepares a host for.
pub const INVITATION_VARIABLE: Variable = Variable::Invitation;
/// The variable that hands a session the key of its member.
pub const KEY_VARIABLE: Variable = Variable::MemberKey;
/// The variable that hands a session the mark by which whoever started its server knows it again.
pub const SESSION_MARK_VARIABLE: Variable = Variable::SessionMark;
/// The variables that hand something to this process for itself, which no program that it starts may see.
pub const WITHHELD_FROM_STARTED_PROGRAMS: [Variable; 2] = [KEY_VARIABLE, SESSION_MARK_VARIABLE];
/// The variable that stands for the owner key's file where none stands.
pub const OWNER_KEY_VARIABLE: Variable = Variable::OwnerKey;
/// The variable a new host takes its setup line from.
pub const HOST_SETUP_VARIABLE: Variable = Variable::HostSetup;
pub const CLAUDE_CONFIG_DIRECTORY_VARIABLE: Variable = Variable::ClaudeConfigDirectory;
/// The variable that Claude Code sets in what it starts, and an editor's extension of it in that editor's terminal.
pub const INSIDE_CLAUDE_CODE_VARIABLE: Variable = Variable::InsideClaudeCode;
pub const MESSAGING_SOCKET_VARIABLE: Variable = Variable::MessagingSocket;
pub const MESSAGING_TOKEN_VARIABLE: Variable = Variable::MessagingToken;
/// The variables that name the web proxy, the first that names one of the web proxy scheme deciding.
pub const WEB_PROXY_VARIABLES: [Variable; 4] = [
    Variable::HttpsProxy,
    Variable::HttpsProxyInLowercase,
    Variable::AllProxy,
    Variable::AllProxyInLowercase,
];
/// The variables that name the hosts reached without the web proxy, those of both counting.
pub const EXEMPT_HOSTS_VARIABLES: [Variable; 2] = [Variable::NoProxy, Variable::NoProxyInLowercase];

/// The text an invitation starts with.
pub const INVITATION_PREFIX: &str = "estafette-invite-1:";
/// The text an owner key's line starts with.
pub const OWNER_LINE_PREFIX: &str = "estafette-owner-1:";
/// The text a setup line starts with.
pub const SETUP_LINE_PREFIX: &str = "estafette-host-setup-1:";
/// The text a member's key starts with where it is handed over, which no public key has.
pub const MEMBER_KEY_PREFIX: &str = "estafette-key-1:";
/// Every kind of line that hands a secret over.
const SECRET_LINES: [SecretLine; 4] = [
    SecretLine::Invitation,
    SecretLine::OwnerKey,
    SecretLine::HostSetup,
    SecretLine::MemberKey,
];
/// What a refusal says belongs where a path is taken.
const A_PATH: &str = "a path";
/// What stands between a line's version and its digits.
const VERSION_END: char = ':';

/// A line that hands a secret over, known by what it starts with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SecretLine {
    Invitation,
    OwnerKey,
    HostSetup,
    MemberKey,
}

impl SecretLine {
    /// The text the line starts with.
    const fn prefix(self) -> &'static str {
        match self {
            Self::Invitation => INVITATION_PREFIX,
            Self::OwnerKey => OWNER_LINE_PREFIX,
            Self::HostSetup => SETUP_LINE_PREFIX,
            Self::MemberKey => MEMBER_KEY_PREFIX,
        }
    }

    /// What a message calls the line.
    const fn name(self) -> &'static str {
        match self {
            Self::Invitation => "an invitation",
            Self::OwnerKey => "an owner key line",
            Self::HostSetup => "a setup line",
            Self::MemberKey => "a member's key",
        }
    }

    /// The variable that takes the line.
    const fn variable(self) -> Variable {
        match self {
            Self::Invitation => INVITATION_VARIABLE,
            Self::OwnerKey => OWNER_KEY_VARIABLE,
            Self::HostSetup => HOST_SETUP_VARIABLE,
            Self::MemberKey => KEY_VARIABLE,
        }
    }

    /// Whether the text holds the start of such a line, of any version and in any case.
    fn starts_in(self, text: &str) -> bool {
        text.to_ascii_lowercase()
            .split(without_its_version(self.prefix()))
            .skip(1)
            .filter_map(|after_kind| after_kind.split_once(VERSION_END))
            .any(|(version, digits)| {
                !version.is_empty()
                    && version.bytes().all(|byte| byte.is_ascii_digit())
                    && digits
                        .trim_start()
                        .starts_with(|character: char| character.is_ascii_hexdigit())
            })
    }
}

/// What an environment variable holds when nothing is amiss.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VariableContent {
    /// Something a path is built from, which messages name.
    Path,
    /// The token of the harness's session.
    SessionToken,
    /// The key of a session's member, and no other line with a secret in it.
    MemberKey,
    /// The mark of a session, which the server that takes it judges and tells the clients of its own inbox socket alone.
    SessionMark,
    /// A line with a secret in it, handed over on purpose.
    SecretLine,
    /// The name of the network that the keeper works on, which the keeper alone judges, and which estafette sets for the keeper of a session that is in a network, but where it stands beside an invitation.
    NetworkName,
    /// A web proxy or the hosts reached without one, which may hold a password and are never told.
    WebProxy,
}

/// Reads a variable of this process, the one place where a program asks its environment for one.
#[must_use]
#[expect(
    clippy::disallowed_methods,
    reason = "the type of the variable holds the list"
)]
pub fn process_variable(variable: Variable) -> Option<OsString> {
    std::env::var_os(variable.name())
}

/// The network's name as the variable for it holds it, none where that is unset or empty, since an empty one names no network.
#[must_use]
pub fn network_named_by_the_variable(
    environment: impl Fn(Variable) -> Option<OsString>,
) -> Option<OsString> {
    environment(Variable::Network).filter(|named| !named.is_empty())
}

/// A line with a secret in it stands where another thing belongs, told by its place alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MisplacedSecretLine {
    line: SecretLine,
    place: &'static str,
    belongs: &'static str,
}

impl fmt::Display for MisplacedSecretLine {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{} holds {} where {} belongs, so it is not shown and nothing was done; take it out, and hand it over through {}",
            self.place,
            self.line.name(),
            self.belongs,
            self.line.variable()
        )
    }
}

impl std::error::Error for MisplacedSecretLine {}

/// Whether the text holds the start of a line that hands a secret over, of any version and in any case.
#[must_use]
pub fn holds_a_secret_line(text: &str) -> bool {
    SECRET_LINES.into_iter().any(|line| line.starts_in(text))
}

/// Refuses a path that holds the start of a line with a secret in it.
///
/// # Errors
///
/// Returns the place the path was given at.
pub fn require_path_without_a_secret_line(
    place: &'static str,
    path: &str,
) -> Result<(), MisplacedSecretLine> {
    require_none_of(SECRET_LINES, place, A_PATH, path)
}

/// Refuses a text that holds the start of one of the lines at the place where another thing belongs.
fn require_none_of(
    lines: impl IntoIterator<Item = SecretLine>,
    place: &'static str,
    belongs: &'static str,
    text: &str,
) -> Result<(), MisplacedSecretLine> {
    lines
        .into_iter()
        .find(|line| line.starts_in(text))
        .map_or(Ok(()), |line| {
            Err(MisplacedSecretLine {
                line,
                place,
                belongs,
            })
        })
}

/// Refuses an environment where a line with a secret in it stands in a listed variable that takes another thing, reading none that has a rule of its own.
///
/// # Errors
///
/// Returns the first such variable.
pub fn require_no_misplaced_secret_line(
    environment: impl Fn(Variable) -> Option<OsString>,
) -> Result<(), MisplacedSecretLine> {
    VARIABLES.into_iter().try_for_each(|variable| {
        let belongs = match variable.content() {
            VariableContent::Path => A_PATH,
            VariableContent::SessionToken => "the session's token",
            VariableContent::MemberKey => "a member's key",
            VariableContent::SessionMark => "the mark of a session",
            VariableContent::SecretLine
            | VariableContent::NetworkName
            | VariableContent::WebProxy => return Ok(()),
        };
        let lines = SECRET_LINES
            .into_iter()
            .filter(|line| line.variable() != variable);
        environment(variable).map_or(Ok(()), |value| {
            require_none_of(lines, variable.name(), belongs, &value.to_string_lossy())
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
    fn session_from_what_it_is_handed_decision_6_the_list_holds_each_variable_that_is_read_with_what_it_holds()
     {
        assert_eq!(
            VARIABLES
                .map(|variable| (variable.name(), variable.content()))
                .as_slice(),
            [
                ("HOME", VariableContent::Path),
                ("XDG_CONFIG_HOME", VariableContent::Path),
                ("XDG_DATA_HOME", VariableContent::Path),
                ("XDG_RUNTIME_DIR", VariableContent::Path),
                ("TMPDIR", VariableContent::Path),
                ("ESTAFETTE_CARDS_DIR", VariableContent::Path),
                ("SSL_CERT_FILE", VariableContent::Path),
                ("SSL_CERT_DIR", VariableContent::Path),
                ("TZ", VariableContent::Path),
                ("PATH", VariableContent::Path),
                ("CLAUDE_CONFIG_DIR", VariableContent::Path),
                ("CLAUDECODE", VariableContent::Path),
                ("CLAUDE_CODE_MESSAGING_SOCKET", VariableContent::Path),
                ("CLAUDE_CODE_MESSAGING_TOKEN", VariableContent::SessionToken),
                ("ESTAFETTE_NETWORK", VariableContent::NetworkName),
                ("ESTAFETTE_INVITATION", VariableContent::SecretLine),
                ("ESTAFETTE_KEY", VariableContent::MemberKey),
                ("ESTAFETTE_SESSION", VariableContent::SessionMark),
                ("ESTAFETTE_OWNER_KEY", VariableContent::SecretLine),
                ("ESTAFETTE_HOST_SETUP", VariableContent::SecretLine),
                ("HTTPS_PROXY", VariableContent::WebProxy),
                ("https_proxy", VariableContent::WebProxy),
                ("ALL_PROXY", VariableContent::WebProxy),
                ("all_proxy", VariableContent::WebProxy),
                ("NO_PROXY", VariableContent::WebProxy),
                ("no_proxy", VariableContent::WebProxy),
            ]
        );
    }

    #[test]
    fn session_from_what_it_is_handed_decision_6_each_line_that_hands_a_secret_over_is_refused_by_the_prefix_it_is_written_with()
     {
        for prefix in SECRET_LINES.map(SecretLine::prefix) {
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

    #[test]
    fn a_key_is_handed_in_decision_4_the_key_variable_takes_the_line_that_belongs_there_and_no_other()
     {
        for line in SECRET_LINES {
            let judged = require_no_misplaced_secret_line(|variable| {
                (variable == KEY_VARIABLE).then(|| format!("{}0a", line.prefix()).into())
            });

            assert_eq!(judged.is_ok(), line.variable() == KEY_VARIABLE, "{line:?}");
        }
    }
}
