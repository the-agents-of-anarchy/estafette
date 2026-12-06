use std::fmt;
use std::fs::{self, File};
use std::path::Path;
use std::process::ExitStatus;
use std::time::Duration;

use estafette::keys::render_public_key;
use serde_json::json;

use crate::handles::unique_handle;
use crate::lab_machine::LabMachine;
use crate::live_host::live_host_to_itself;
use crate::live_network::LiveNetwork;
use crate::mcp_server::{INIT_TOOL, McpServer, call_succeeded, init_arguments};
use crate::scratch_machine::Card;
use crate::scratch_machine::this_process_directory::fresh_directory_of_this_process_in;
use crate::tail::{
    PresenceLineRefusal, PrintedAddr, PrintedPresence, Tail, columns_of_presence_of,
    presence_line_of, printed_presence,
};
use crate::timed_step::timed;

/// How long `tail` may take to print the presence a member answers its join with.
const PRESENCE_WAIT: Duration = Duration::from_secs(60);
/// The handle base of the member a test starts.
const MEMBER: &str = "amy";
/// The description the member gives at init, which its card's public mapping then holds (spec 3.10).
const DESCRIPTION: &str = "a member whose presence tail prints whole";
/// The init tool's argument holding the description (spec 3.10).
const DESCRIPTION_ARGUMENT: &str = "description";
/// The observer command that prints each gossip payload as it arrives (spec 3.13).
const TAIL_COMMAND: &str = "tail";
/// The flag that keeps a command from writing a trace (spec/observability.md decision 3).
const NO_DEBUG_FLAG: &str = "--no-debug";
/// The word every announcement and file of a trace carries, looked for on standard error alone.
const TRACE_WORD: &str = "trace";
/// How a command opens the line that announces its trace files on standard error (`Trace::announcement` in `core/src/trace/mod.rs`), looked for on standard output with the trace directory's own path.
const TRACE_ANNOUNCEMENT_START: &str = "writing the debug trace:";
/// The directory under a fresh scratch directory that holds the file `tail`'s standard error is written to.
const STANDARD_ERROR_DIRECTORY: &str = "tail-standard-error";
/// The file `tail`'s standard error is written to.
const STANDARD_ERROR_FILE: &str = "tail.stderr";

/// A member on a machine of its own that claimed a card describing itself, serving until dropped, its process ending before its machine.
struct DescribedMember {
    _server: McpServer,
    _machine: LabMachine,
    card: Card,
    handle: String,
}

impl DescribedMember {
    /// Claims a fresh card requesting a fresh handle, with the description, on a fresh machine joined to the live network, requiring the claim to succeed.
    #[track_caller]
    fn claimed(network: &LiveNetwork) -> Self {
        let machine = LabMachine::joined("t13-member", network);
        let handle = unique_handle(MEMBER);
        let card = machine.scratch().create_card(&handle, &handle);
        let mut server = machine.start_server();
        let mut arguments = init_arguments(&card.name);
        arguments[DESCRIPTION_ARGUMENT] = json!(DESCRIPTION);
        let claim = server.call(INIT_TOOL, &arguments);
        assert!(call_succeeded(&claim), "{claim}");
        Self {
            _server: server,
            _machine: machine,
            card,
            handle,
        }
    }

    /// The card as `tail` prints it.
    fn card_key(&self) -> String {
        render_public_key(&self.card.id)
    }
}

/// The `public` column a presence of the described member prints.
fn printed_public() -> String {
    json!({ (DESCRIPTION_ARGUMENT): DESCRIPTION }).to_string()
}

/// The lines `tail` printed up to and including the first presence of the member, requiring it within the wait.
#[track_caller]
fn lines_until_presence_of(tail: &Tail, member: &DescribedMember) -> Vec<String> {
    let card = member.card_key();
    tail.lines_until(
        &format!("presence of {}", member.handle),
        PRESENCE_WAIT,
        |line| columns_of_presence_of(line, &card).is_some(),
    )
}

/// Requires the presence line to hold, in each of its ten columns, what the member's presence holds: its card, handle, description and no inbox client.
#[track_caller]
fn assert_presence_whole(line: &str, member: &DescribedMember) {
    assert_eq!(
        presence_fault(
            line,
            &member.card_key(),
            &member.handle,
            &printed_public(),
            false
        ),
        Ok(())
    );
}

/// The card, handle, public and attached flag of a presence, in the order a presence line prints them.
type PresenceColumns = (String, String, String, bool);

/// Why a presence line `tail` printed is not the presence of the member it should hold.
#[derive(Debug, PartialEq, Eq)]
enum PresenceFault {
    /// The line is no well formed presence line.
    Malformed(PresenceLineRefusal),
    /// The line holds other values than the member's.
    Differs {
        printed: Box<PresenceColumns>,
        expected: Box<PresenceColumns>,
        line: String,
    },
}

impl fmt::Display for PresenceFault {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(refusal) => fmt::Display::fmt(refusal, formatter),
            Self::Differs {
                printed,
                expected,
                line,
            } => write!(
                formatter,
                "the presence line holds (card, handle, public, attached) {printed:?} where the member's are {expected:?}: {line}"
            ),
        }
    }
}

/// The values a presence line holds, owned.
fn presence_columns(card: &str, handle: &str, public: &str, attached: bool) -> PresenceColumns {
    (
        card.to_owned(),
        handle.to_owned(),
        public.to_owned(),
        attached,
    )
}

/// Whether the presence line is well formed and holds the card, handle, public and attached flag given, the fault naming what differs when it does not.
fn presence_fault(
    line: &str,
    card: &str,
    handle: &str,
    public: &str,
    attached: bool,
) -> Result<(), PresenceFault> {
    let presence = printed_presence(line).map_err(PresenceFault::Malformed)?;
    let printed = presence_columns(
        &presence.card,
        &presence.handle,
        &presence.public,
        presence.attached,
    );
    let expected = presence_columns(card, handle, public, attached);
    if printed == expected {
        Ok(())
    } else {
        Err(PresenceFault::Differs {
            printed: Box::new(printed),
            expected: Box::new(expected),
            line: line.to_owned(),
        })
    }
}

/// The lines of the text that hold any of the markers.
fn lines_naming_any<'text>(text: &'text str, markers: &[&str]) -> Vec<&'text str> {
    text.lines()
        .filter(|line| markers.iter().any(|marker| line.contains(marker)))
        .collect()
}

/// Whether nothing stands at the trace directory, the refusal naming it when something does.
fn no_trace_directory_fault(directory: &Path) -> Result<(), String> {
    if directory.exists() {
        Err(format!("{} exists", directory.display()))
    } else {
        Ok(())
    }
}

/// The command `tail` of the network on the observer's machine with the flags.
fn tail_command(
    observer: &LabMachine,
    network: &LiveNetwork,
    flags: &[&str],
) -> std::process::Command {
    let mut command = observer.scratch().command();
    command.args([TAIL_COMMAND, network.name()]).args(flags);
    command
}

/// The exit status of an interrupted `tail`, required to be success.
#[track_caller]
fn assert_exited_in_success(exit: ExitStatus) {
    assert!(exit.success(), "tail exited with {exit:?} once interrupted");
}

#[cfg(test)]
mod on_the_live_network {
    use super::*;

    /// Spec 3.13: `tail` on a machine of its own prints a member's presence on standard output as one line of ten tab-separated columns, each holding what the member's presence holds, and exits with status 0 once interrupted.
    #[test]
    fn spec_3_13_tail_prints_a_members_presence_as_one_whole_line_and_exits_zero_once_interrupted()
    {
        let _live_host = live_host_to_itself();
        let network = LiveNetwork::from_environment();
        let member = timed("the member claiming its card", || {
            DescribedMember::claimed(&network)
        });
        let observer = LabMachine::joined("t13-tail", &network);

        let tail = timed("tail joined through the live host", || {
            Tail::start(observer.scratch(), tail_command(&observer, &network, &[]))
        });
        let printed = lines_until_presence_of(&tail, &member);
        let exit = timed("tail interrupted", || tail.interrupted_exit());

        assert_presence_whole(printed.last().unwrap(), &member);
        assert_exited_in_success(exit);
    }

    /// Spec 3.13 with spec/observability.md decision 3: `tail --no-debug` prints a member's presence on standard output, names no trace on standard error nor on standard output up to its first presence line, leaves no trace directory under its data directory once it ended, and exits with status 0.
    #[test]
    fn spec_3_13_tail_with_no_debug_prints_a_members_presence_names_no_trace_and_leaves_no_trace_directory()
     {
        let _live_host = live_host_to_itself();
        let network = LiveNetwork::from_environment();
        let member = timed("the member claiming its card", || {
            DescribedMember::claimed(&network)
        });
        let observer = LabMachine::joined("t13-tail-no-debug", &network);
        let standard_error_file =
            fresh_directory_of_this_process_in(&std::env::temp_dir(), STANDARD_ERROR_DIRECTORY)
                .unwrap()
                .join(STANDARD_ERROR_FILE);

        let tail = timed("tail --no-debug joined through the live host", || {
            Tail::start_recording_standard_error(
                observer.scratch(),
                tail_command(&observer, &network, &[NO_DEBUG_FLAG]),
                File::create(&standard_error_file).unwrap(),
            )
        });
        let printed = lines_until_presence_of(&tail, &member);
        let exit = timed("tail --no-debug interrupted", || tail.interrupted_exit());

        assert_presence_whole(printed.last().unwrap(), &member);
        let directory = observer.observer_traces_directory();
        let directory_text = directory.to_string_lossy();
        assert_eq!(
            lines_naming_any(
                &printed.join("\n"),
                &[&directory_text, TRACE_ANNOUNCEMENT_START]
            ),
            Vec::<&str>::new()
        );
        let standard_error = fs::read_to_string(&standard_error_file).unwrap();
        assert_eq!(
            lines_naming_any(&standard_error, &[TRACE_WORD]),
            Vec::<&str>::new()
        );
        assert_eq!(no_trace_directory_fault(&directory), Ok(()));
        assert_exited_in_success(exit);
    }
}

#[cfg(test)]
mod fixtures {
    use super::*;

    const CARD: &str = "abababababababababababababababababababababababababababababababab";
    const MAC: &str = "cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd";
    const SIGNATURE: &str = "efefefefefefefefefefefefefefefefefefefefefefefefefefefefefefefef\
                             fefefefefefefefefefefefefefefefefefefefefefefefefefefefefefefefe";
    const HANDLE: &str = "amy7";
    const PUBLIC: &str = r#"{"description":"d"}"#;
    const RELAY: &str = "https://relay.example/";
    const SEQ: u64 = 3;

    fn presence_line(card: &str, handle: &str, public: &str, attached: bool) -> String {
        presence_line_of(
            &PrintedPresence {
                card: card.to_owned(),
                handle: handle.to_owned(),
                public: public.to_owned(),
                attached,
                addr: PrintedAddr {
                    relays: vec![RELAY.to_owned()],
                    direct: Vec::new(),
                },
                seq: SEQ,
            },
            MAC,
            SIGNATURE,
        )
    }

    /// Requires the fault of the line against the member's own card, handle, public and no inbox client to name the four values the line printed.
    #[track_caller]
    fn assert_faults_printing(line: &str, printed: (&str, &str, &str, bool)) {
        let fault = presence_fault(line, CARD, HANDLE, PUBLIC, false).unwrap_err();

        assert_eq!(
            fault,
            PresenceFault::Differs {
                printed: Box::new(presence_columns(printed.0, printed.1, printed.2, printed.3)),
                expected: Box::new(presence_columns(CARD, HANDLE, PUBLIC, false)),
                line: line.to_owned(),
            }
        );
    }

    /// Proves a fixture of spec 3.13.
    #[test]
    fn lab_support_a_presence_line_holding_the_members_card_handle_public_and_attached_has_no_fault()
     {
        let line = presence_line(CARD, HANDLE, PUBLIC, false);

        assert_eq!(presence_fault(&line, CARD, HANDLE, PUBLIC, false), Ok(()));
    }

    /// Proves a fixture of spec 3.13.
    #[test]
    fn lab_support_a_presence_line_of_another_card_is_a_fault() {
        let other = "babababababababababababababababababababababababababababababababa";
        let line = presence_line(other, HANDLE, PUBLIC, false);

        assert_faults_printing(&line, (other, HANDLE, PUBLIC, false));
    }

    /// Proves a fixture of spec 3.13.
    #[test]
    fn lab_support_a_presence_line_of_another_handle_is_a_fault() {
        let line = presence_line(CARD, "bob7", PUBLIC, false);

        assert_faults_printing(&line, (CARD, "bob7", PUBLIC, false));
    }

    /// Proves a fixture of spec 3.13.
    #[test]
    fn lab_support_a_presence_line_of_another_public_is_a_fault() {
        let line = presence_line(CARD, HANDLE, "{}", false);

        assert_faults_printing(&line, (CARD, HANDLE, "{}", false));
    }

    /// Proves a fixture of spec 3.13.
    #[test]
    fn lab_support_a_presence_line_with_the_other_attached_flag_is_a_fault() {
        let line = presence_line(CARD, HANDLE, PUBLIC, true);

        assert_faults_printing(&line, (CARD, HANDLE, PUBLIC, true));
    }

    /// Proves a fixture of spec 3.13.
    #[test]
    fn lab_support_a_line_that_is_no_presence_line_is_a_fault() {
        let line = "presence\t1\tabab";

        let fault = presence_fault(line, CARD, HANDLE, PUBLIC, false).unwrap_err();

        assert_eq!(
            fault,
            PresenceFault::Malformed(PresenceLineRefusal::WrongColumnCount {
                columns: 3,
                line: line.to_owned(),
            })
        );
    }

    /// Proves a fixture of observability decision 3.
    #[test]
    fn lab_support_a_standard_output_line_naming_the_trace_directory_or_the_announcement_is_found()
    {
        let text = format!(
            "presence\t1\n{TRACE_ANNOUNCEMENT_START} a and b\ninfrastructure\t/d/estafette/traces/x\n"
        );

        assert_eq!(
            lines_naming_any(&text, &["/d/estafette/traces", TRACE_ANNOUNCEMENT_START]),
            vec![
                format!("{TRACE_ANNOUNCEMENT_START} a and b"),
                "infrastructure\t/d/estafette/traces/x".to_owned()
            ]
        );
    }

    /// Proves a fixture of observability decision 3.
    #[test]
    fn lab_support_a_correct_host_line_with_the_letters_of_trace_in_a_column_is_not_found() {
        let line = "infrastructure\t1\thost\thttps://traceroute.example/\t{}\t7";

        assert_eq!(
            lines_naming_any(line, &["/d/estafette/traces", TRACE_ANNOUNCEMENT_START]),
            Vec::<&str>::new()
        );
    }

    /// Proves a fixture of observability decision 3.
    #[test]
    fn lab_support_a_standard_error_line_with_the_word_trace_is_found() {
        assert_eq!(
            lines_naming_any("first\nwriting the debug trace: a\n", &[TRACE_WORD]),
            vec!["writing the debug trace: a"]
        );
    }

    /// Proves a fixture of spec 3.13.
    #[test]
    fn lab_support_a_text_naming_none_of_the_markers_yields_no_line() {
        assert_eq!(
            lines_naming_any("presence\t1\nthe tail ended\n", &[TRACE_WORD]),
            Vec::<&str>::new()
        );
    }

    /// Proves a fixture of observability decision 3.
    #[test]
    fn lab_support_a_trace_directory_that_stands_is_a_fault_naming_it() {
        let directory =
            fresh_directory_of_this_process_in(&std::env::temp_dir(), "trace-fixture").unwrap();

        let fault = no_trace_directory_fault(&directory).unwrap_err();

        assert!(fault.contains(&directory.display().to_string()), "{fault}");
    }

    /// Proves a fixture of observability decision 3.
    #[test]
    fn lab_support_a_trace_directory_that_does_not_stand_is_no_fault() {
        let held =
            fresh_directory_of_this_process_in(&std::env::temp_dir(), "trace-fixture").unwrap();

        assert_eq!(no_trace_directory_fault(&held.join("absent")), Ok(()));
    }
}
