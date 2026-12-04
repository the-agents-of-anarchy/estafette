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
use crate::tail::{Tail, columns_of_presence_of, printed_presence};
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
/// The word every announcement and file of a trace carries.
const TRACE_WORD: &str = "trace";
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
    let presence = printed_presence(line).unwrap_or_else(|refusal| panic!("{refusal}"));
    assert_eq!(
        (
            presence.card,
            presence.handle,
            presence.public,
            presence.attached
        ),
        (
            member.card_key(),
            member.handle.clone(),
            printed_public(),
            false
        ),
        "{line}"
    );
}

/// The lines of the text that name a trace.
fn lines_naming_a_trace(text: &str) -> Vec<&str> {
    text.lines()
        .filter(|line| line.contains(TRACE_WORD))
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

    /// Spec 3.13 with spec/observability.md decision 3: `tail --no-debug` prints a member's presence on standard output, names no trace on either stream, leaves no trace directory under its data directory once it ended, and exits with status 0.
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
        assert_eq!(
            lines_naming_a_trace(&printed.join("\n")),
            Vec::<&str>::new()
        );
        let standard_error = fs::read_to_string(&standard_error_file).unwrap();
        assert_eq!(lines_naming_a_trace(&standard_error), Vec::<&str>::new());
        assert_eq!(
            no_trace_directory_fault(&observer.observer_traces_directory()),
            Ok(())
        );
        assert_exited_in_success(exit);
    }
}

#[cfg(test)]
mod fixtures {
    use super::*;

    #[test]
    fn spec_3_13_a_text_with_a_line_naming_a_trace_yields_that_line_alone() {
        let text = "presence\t1\twriting the debug trace: a and b\nsecond line\n";

        assert_eq!(
            lines_naming_a_trace(text),
            vec!["presence\t1\twriting the debug trace: a and b"]
        );
    }

    #[test]
    fn spec_3_13_a_text_naming_no_trace_yields_no_line() {
        assert_eq!(
            lines_naming_a_trace("presence\t1\nthe tail ended\n"),
            Vec::<&str>::new()
        );
    }

    #[test]
    fn observability_decision_3_a_trace_directory_that_stands_is_a_fault_naming_it() {
        let directory =
            fresh_directory_of_this_process_in(&std::env::temp_dir(), "trace-fixture").unwrap();

        let fault = no_trace_directory_fault(&directory).unwrap_err();

        assert!(fault.contains(&directory.display().to_string()), "{fault}");
    }

    #[test]
    fn observability_decision_3_a_trace_directory_that_does_not_stand_is_no_fault() {
        let held =
            fresh_directory_of_this_process_in(&std::env::temp_dir(), "trace-fixture").unwrap();

        assert_eq!(no_trace_directory_fault(&held.join("absent")), Ok(()));
    }
}
