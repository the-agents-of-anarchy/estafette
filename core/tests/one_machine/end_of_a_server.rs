use std::path::{Path, PathBuf};

use estafette::dirs::TraceFileKind;
use estafette_trace_reader::{TraceLine, stopped_trace_lines_of, trace_files_in};

use crate::scratch_machine::ScratchMachine;

/// The number of the only server a test starts on its machine.
const ONLY_SERVER: u32 = 0;

/// The inbox socket of the running server of that process id, requiring that it stands, so its absence later tells of a removal.
#[track_caller]
pub fn standing_inbox_socket(machine: &ScratchMachine, process_id: u32) -> PathBuf {
    let socket = machine.directories().inbox_socket_file(process_id);
    assert!(socket.exists(), "no inbox socket at {}", socket.display());
    socket
}

/// The events of the only server the machine started, once it ended, requiring that its inbox socket is removed and that each of its trace files ends at its last line.
#[track_caller]
pub fn events_of_an_end_that_left_nothing(
    machine: &ScratchMachine,
    inbox_socket: &Path,
) -> Vec<TraceLine> {
    assert!(
        !inbox_socket.exists(),
        "the ended server left its inbox socket {}",
        inbox_socket.display()
    );
    let traces = machine.traces_directory_of_member(ONLY_SERVER);
    let [events, _raw] = [TraceFileKind::Events, TraceFileKind::Raw].map(|kind| {
        let files = trace_files_in(&traces, kind).unwrap();
        let [file] = files.as_slice() else {
            panic!("not one {kind:?} file of the ended server: {files:?}");
        };
        stopped_trace_lines_of(file).unwrap_or_else(|failure| panic!("{failure}"))
    });
    events
}

#[cfg(test)]
mod a_server_that_never_joined {
    use std::io::{BufRead, BufReader, ErrorKind, Write};
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    use std::path::Path;
    use std::process::{ExitStatus, Stdio};
    use std::time::Duration;

    use estafette::node::ShutdownSignal;

    use super::{ONLY_SERVER, events_of_an_end_that_left_nothing, standing_inbox_socket};
    use crate::local_network::LocalNetwork;
    use crate::mcp_server::SERVER_EXITS_WITHIN;
    use crate::member::{Member, wait_for_first_line_named};
    use crate::member_events::MemberEvents;
    use crate::real_keeper::real_keeper;
    use crate::scratch_machine::{KeptFilesPolicy, asking};

    /// How long a server that never joined may run on after what ends it, less than a harness waits before it kills the server of a closed session.
    const ENDS_WITHIN: Duration = Duration::from_millis(300);
    /// The event a server records for each signal it receives (spec 3.9).
    const SIGNAL_RECEIVED_EVENT: &str = "process.signal_received";
    /// The event a server records at the end of its standard input (spec 3.9).
    const INPUT_ENDED_EVENT: &str = "process.input_ended";
    /// The event a server records for each tool call it answers.
    const TOOL_ANSWERED_EVENT: &str = "tool.answered";
    /// The event a server records once its session is over and its runtime is shut down.
    const EXITED_EVENT: &str = "process.exited";

    /// How long a server may take to answer a call: chosen, not measured, so only a hung server fails it.
    const ANSWERS_WITHIN: Duration = Duration::from_secs(60);
    /// How the test names the server whose answers it does not read.
    const UNREAD_SERVER: &str = "server-whose-answers-nobody-reads";
    /// What an MCP client writes to open a session with a server.
    const HANDSHAKE: &str = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"unread","version":"0"}}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        "\n",
    );
    /// The call of the tool that tells who is here.
    const PEERS_CALL: &str = concat!(
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"peers","arguments":{}}}"#,
        "\n",
    );

    /// Writes to the stream until it holds all it can, so the next write to it blocks for as long as nobody reads it.
    fn fill(stream: &mut UnixStream) {
        stream.set_nonblocking(true).unwrap();
        let full = std::iter::repeat_with(|| stream.write_all(b" "))
            .find_map(Result::err)
            .map(|failure| failure.kind());
        assert_eq!(full, Some(ErrorKind::WouldBlock));
        stream.set_nonblocking(false).unwrap();
    }

    /// Requires that the server succeeded, left no socket and no uncut trace, and by its own clock was over within the bound of the event that names what ended it.
    #[track_caller]
    fn assert_ended_at_once_leaving_nothing(
        network: &LocalNetwork,
        inbox_socket: &Path,
        exit: ExitStatus,
        ending_event: &str,
    ) {
        assert!(exit.success(), "{exit}");
        let events = events_of_an_end_that_left_nothing(network.machine(), inbox_socket);
        let recorded_at = |event: &str| {
            let line = events
                .iter()
                .find(|line| line.event == event)
                .unwrap_or_else(|| panic!("no {event} in {events:?}"));
            Duration::from_millis(line.mono_ms.0)
        };
        let ran_on = recorded_at(EXITED_EVENT)
            .checked_sub(recorded_at(ending_event))
            .unwrap();
        assert!(
            ran_on < ENDS_WITHIN,
            "the end of a server that never joined took {ran_on:?} from {ending_event} to {EXITED_EVENT}, not under {ENDS_WITHIN:?}"
        );
    }

    /// Starts a server that joins nothing, ends it as handed in, and requires that it ends at once and leaves nothing.
    #[track_caller]
    fn assert_ends_at_once(test_tag: &str, ending_event: &str, end: impl FnOnce(&mut Member)) {
        let network = LocalNetwork::create(test_tag, &KeptFilesPolicy::from_environment());
        let mut server = network.start_member();
        let inbox_socket = standing_inbox_socket(network.machine(), server.process_id());

        end(&mut server);
        let exit = server.server_mut().wait_for_exit();

        assert_ended_at_once_leaving_nothing(&network, &inbox_socket, exit, ending_event);
    }

    #[test]
    fn spec_3_9_ends_within_300_ms_of_sigint_and_leaves_nothing() {
        assert_ends_at_once("never-int", SIGNAL_RECEIVED_EVENT, |server| {
            server.signal(ShutdownSignal::Interrupt);
        });
    }

    #[test]
    fn spec_3_9_ends_within_300_ms_of_sigterm_and_leaves_nothing() {
        assert_ends_at_once("never-term", SIGNAL_RECEIVED_EVENT, |server| {
            server.signal(ShutdownSignal::Terminate);
        });
    }

    #[test]
    fn spec_3_9_ends_within_300_ms_of_sighup_and_leaves_nothing() {
        assert_ends_at_once("never-hup", SIGNAL_RECEIVED_EVENT, |server| {
            server.signal(ShutdownSignal::Hangup);
        });
    }

    #[test]
    fn spec_3_9_ends_within_300_ms_of_the_end_of_its_input_and_leaves_nothing() {
        assert_ends_at_once("never-eof", INPUT_ENDED_EVENT, |server| {
            server.server_mut().close_standard_input();
        });
    }

    #[test]
    fn spec_3_9_ends_within_300_ms_of_the_end_of_its_input_while_nobody_reads_its_answers() {
        let network = LocalNetwork::create("never-read", &KeptFilesPolicy::from_environment());
        let machine = network.machine();
        let (answers, mut server_output) = UnixStream::pair().unwrap();
        answers.set_read_timeout(Some(ANSWERS_WITHIN)).unwrap();
        let mut server = machine.spawn_owned(
            machine
                .member_command(ONLY_SERVER)
                .arg("mcp")
                .args(asking(&real_keeper()))
                .stdin(Stdio::piped())
                .stdout(OwnedFd::from(server_output.try_clone().unwrap()))
                .stderr(Stdio::null()),
            UNREAD_SERVER,
        );
        let mut requests = server.child_mut().stdin.take().unwrap();
        requests.write_all(HANDSHAKE.as_bytes()).unwrap();
        BufReader::new(&answers)
            .read_line(&mut String::new())
            .unwrap_or_else(|failure| {
                panic!("no answer to the handshake within {ANSWERS_WITHIN:?}: {failure}")
            });
        let inbox_socket = standing_inbox_socket(machine, server.child().id());
        fill(&mut server_output);
        requests.write_all(PEERS_CALL.as_bytes()).unwrap();
        wait_for_first_line_named(
            &MemberEvents::new(
                UNREAD_SERVER,
                &machine.traces_directory_of_member(ONLY_SERVER),
            ),
            TOOL_ANSWERED_EVENT,
            ANSWERS_WITHIN,
        );

        drop(requests);
        let exit = server.exit_within(SERVER_EXITS_WITHIN);

        assert_ended_at_once_leaving_nothing(&network, &inbox_socket, exit, INPUT_ENDED_EVENT);
    }
}
