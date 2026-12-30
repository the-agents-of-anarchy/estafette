use std::ffi::{OsStr, OsString};
use std::fs::Permissions;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::ExitStatusExt;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::time::{Duration, Instant};

#[path = "common/bounded_command.rs"]
mod bounded_command;
mod common;
#[cfg(test)]
#[path = "common/files_under_a_root.rs"]
mod files_under_a_root;
#[cfg(test)]
#[path = "common/mcp_session.rs"]
mod mcp_session;
#[path = "common/nobody_has_that_name.rs"]
mod nobody_has_that_name;
#[path = "common/process_limits.rs"]
mod process_limits;
#[path = "common/real_keeper.rs"]
mod real_keeper;
#[path = "common/runtime_directory.rs"]
mod runtime_directory;
#[path = "common/telling_ps.rs"]
mod telling_ps;
use runtime_directory::runtime_directory_of;
#[cfg(test)]
#[path = "support/file_growth.rs"]
mod file_growth;
#[cfg(test)]
#[path = "support/member_events.rs"]
mod member_events;
#[cfg(test)]
#[path = "support/node_start.rs"]
mod node_start;
#[path = "common/remove_scratch.rs"]
mod remove_scratch;
#[path = "common/since_every_frame.rs"]
mod since_every_frame;
#[cfg(test)]
#[path = "support/trace_files.rs"]
mod trace_files;

use bounded_command::{
    COMMAND_ENDS_WITHIN, OutputWithinBound, SIGNAL_COMMAND, reaped_within, wait_with_output_within,
};
use common::this_process_directory;
use estafette::keeper::KEEPER_FLAG;
use estafette_private_entry::OPEN_FILES_ENOUGH_FOR_A_LONG_SESSION;
use estafette_trace::Variable;
use files_under_a_root::{
    DATA_HOME, beside_the_keeper, binary, create_network, program_under, type_to_the_keeper,
};
use mcp_session::Session;
use member_events::{COUNTERS_EVENT, MemberEvents};
use nobody_has_that_name::nobody_has_that_name;
use node_start::{NODE_START_MOMENT, is_counters_snapshot_of_moment};
use process_limits::{
    CORE_LIMIT_WITHOUT_A_DUMP, RAISED_CORE_LIMIT, UNRAISABLE_CORE_LIMIT, under_core_limit,
    under_ulimit,
};
use serde_json::json;
use since_every_frame::SPEC_SINCE_EVERY_FRAME;
use telling_ps::{CORE_LIMIT_TOLD_FILE, search_path_to_a_telling_ps};

const SHORT_SCRATCH_PARENT: &str = "/tmp";
const SCRATCH_PREFIX: &str = "estafette-binary-observer";
const BINARY: &str = env!("CARGO_BIN_EXE_estafette");
const NETWORK: &str = "lab";
const ABSENT_NETWORK: &str = "absent";
/// A path at which no keeper stands.
const NO_KEEPER: &str = "/nowhere/estafette-keeper";
const HANDLE: &str = "bob";
/// The domain of a host that nobody runs, which no resolver answers.
const HOST_DOMAIN: &str = "relay.estafette.invalid";
const NO_DEBUG: &str = "--no-debug";
#[cfg(feature = "relay")]
const RELAY_BIND_ADDRESS: &str = "127.0.0.1";
#[cfg(feature = "relay")]
const RELAY_DOMAIN: &str = "relay.example";
const BODY: &str = "hello";
const READ_AND_SEARCH_ONLY_MODE: u32 = 0o500;
const OWNER_ONLY_DIRECTORY_MODE: u32 = 0o700;
const INTERRUPTED_COMMAND_ENDS_WITHIN: Duration = Duration::from_millis(1500);
const SIGINT_NUMBER: i32 = 2;
const NODE_RUNS_WITHIN: Duration = Duration::from_secs(10);
const COMMAND_LABEL: &str = "the command";
/// A process id above the largest any system hands out, so no process table holds it.
const PROCESS_ID_NOBODY_HAS: u32 = 4_000_000_000;
/// A `ps` that ran and could not answer, its exit status neither "found" nor "absent".
const PS_THAT_ENDS_BADLY: &str = "#!/bin/sh\nexit 2\n";
/// The file of a test's scratch into which the `ps` that tells its limit of open files writes the soft and the hard one.
const OPEN_FILE_LIMIT_TOLD_FILE: &str = "open-file-limit";
/// The directory of a test's scratch that holds the `ps` that tells its limit of open files.
const OPEN_FILE_TELLING_PS_DIRECTORY: &str = "tells-open-files";
/// The options of `ulimit` that set the soft and the hard limit of open files.
const BOTH_OPEN_FILE_LIMITS: &str = "-n";
/// The options of `ulimit` that set the soft limit of open files alone.
const SOFT_OPEN_FILE_LIMIT: &str = "-S -n";
/// The soft limit of open files of a process that macOS starts from its desktop.
const FEW_OPEN_FILES: &str = "256";
/// A hard limit of open files below what a long session needs.
const HARD_LIMIT_BELOW_ENOUGH: &str = "1000";
/// A soft limit of open files above what a long session needs.
const SOFT_LIMIT_ABOVE_ENOUGH: &str = "20000";
/// A hard limit of open files above `SOFT_LIMIT_ABOVE_ENOUGH`.
const HARD_LIMIT_ABOVE_ENOUGH: &str = "30000";
/// The program of macOS that runs another under a profile of its sandbox.
#[cfg(target_os = "macos")]
const SANDBOX_EXECUTABLE: &str = "/usr/bin/sandbox-exec";
/// The flag of `SANDBOX_EXECUTABLE` that takes the profile from the next argument.
#[cfg(target_os = "macos")]
const SANDBOX_PROFILE_FLAG: &str = "-p";
/// The profiles under which macOS refuses a process the system call that reads its limits, `getrlimit`, number 194, and the one that sets them, `setrlimit`, number 195.
#[cfg(target_os = "macos")]
const PROFILES_THAT_REFUSE_A_LIMIT_CALL: [&str; 2] = [
    "(version 1)(allow default)(deny syscall-unix (syscall-number 194))",
    "(version 1)(allow default)(deny syscall-unix (syscall-number 195))",
];
const EXECUTABLE_MODE: u32 = 0o755;
const NOT_EXECUTABLE_MODE: u32 = 0o644;
const UNSEARCHABLE_MODE: u32 = 0o000;
/// A directory whose files can be opened by name and not listed.
const UNLISTABLE_DIRECTORY_MODE: u32 = 0o300;
/// Listed by its owner, never entered.
const UNENTERABLE_DIRECTORY_MODE: u32 = 0o600;
/// The number the operating system gives for a refused permission, `EACCES` of errno(2).
const PERMISSION_DENIED: i32 = 13;
/// A shell that waits for one line of its input, then becomes the program its arguments name, under the same process id.
const RUN_AFTER_ONE_LINE: &str = "read -r go; exec \"$0\" \"$@\"";
const FAILURE_CODE: i32 = 1;
/// The `kill` flag of SIGINT, the signal whose prompt end spec 3.13 asks of an interrupted command.
const INTERRUPT_SIGNAL_FLAG: &str = "-INT";

fn run_binary(root: &Path, arguments: &[impl AsRef<OsStr>]) -> io::Result<Output> {
    binary(root)
        .args(arguments)
        .output_within(COMMAND_ENDS_WITHIN)
}

fn short_scratch_root(test_name: &str) -> io::Result<PathBuf> {
    common::this_process_directory::fresh_directory_of_this_process_in(
        Path::new(SHORT_SCRATCH_PARENT),
        &format!("eo-{test_name}"),
    )
}

/// A scratch root removed on every way out of the scope that holds it, a removal that fails failing the test unless it is already failing, and then reported on standard error.
struct ScratchRemovedOnDrop {
    path: PathBuf,
}

impl Drop for ScratchRemovedOnDrop {
    fn drop(&mut self) {
        if let Err(failure) = remove_scratch::remove_scratch(&self.path) {
            let report = format!("scratch not removed: {failure}");
            assert!(std::thread::panicking(), "{report}");
            drop(writeln!(io::stderr(), "{report}"));
        }
    }
}

/// Sends the signal to the process, failing with an error naming the signal and the process id when `kill` does not succeed.
fn signal_process(signal: &str, process_id: u32) -> io::Result<()> {
    let sent = Command::new(SIGNAL_COMMAND)
        .args([signal, &process_id.to_string()])
        .status()?;
    if sent.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "{SIGNAL_COMMAND} {signal} {process_id}: {sent}"
        )))
    }
}

/// Fails with the claim when it does not hold.
fn require(holds: bool, claim: &str) -> io::Result<()> {
    if holds {
        Ok(())
    } else {
        Err(io::Error::other(claim.to_owned()))
    }
}

/// Runs the command with the debug flag off and requires that it wrote no trace (spec/observability.md decision 3).
fn run_with_no_debug_writing_no_trace(root: &Path, arguments: &[String]) -> io::Result<Output> {
    let without_trace = run_binary(root, &[arguments, &[NO_DEBUG.to_owned()]].concat())?;
    require(
        !trace_files::traces_directory(&root.join(DATA_HOME)).exists(),
        "the command run with --no-debug wrote a trace directory",
    )?;
    Ok(without_trace)
}

/// Runs the command by default and requires standard error to differ from the run without a trace by the announcement alone, with the same standard output and status (spec/observability.md decision 3).
fn require_default_run_adds_the_announcement_alone(
    root: &Path,
    arguments: &[String],
    without_trace: &Output,
) -> io::Result<()> {
    let by_default = run_binary(root, arguments)?;

    let announcement = trace_files::announcement_of_one_run(&root.join(DATA_HOME));
    let stderr_without_trace = String::from_utf8_lossy(&without_trace.stderr);
    let stderr_by_default = String::from_utf8_lossy(&by_default.stderr);
    require(
        stderr_by_default == format!("{announcement}{stderr_without_trace}"),
        &format!(
            "standard error by default is {stderr_by_default:?}, not the announcement {announcement:?} then {stderr_without_trace:?}"
        ),
    )?;
    require(
        by_default.stdout == without_trace.stdout,
        "the flag changed standard output",
    )?;
    require(
        by_default.status.code() == without_trace.status.code(),
        "the flag changed the exit status",
    )
}

/// Compares the command run with the debug flag off against the default run on one fresh network (spec/observability.md decision 3).
fn compare_no_debug_with_the_default_run(test_name: &str, arguments: &[String]) -> io::Result<()> {
    let scratch = ScratchRemovedOnDrop {
        path: short_scratch_root(test_name)?,
    };
    let root = scratch.path.as_path();
    create_network(root, NETWORK);

    let without_trace = run_with_no_debug_writing_no_trace(root, arguments)?;
    require_default_run_adds_the_announcement_alone(root, arguments, &without_trace)
}

#[test]
fn binary_show_peers_with_no_debug_writes_no_trace_and_by_default_adds_one_first_line_of_spec_3_13()
{
    compare_no_debug_with_the_default_run(
        "show_peers_no_debug",
        &beside_the_keeper("show-peers", &[]),
    )
    .unwrap();
}

#[test]
fn binary_doctor_with_no_debug_writes_no_trace_and_by_default_adds_one_first_line_of_spec_3_13() {
    compare_no_debug_with_the_default_run("doctor_no_debug", &beside_the_keeper("doctor", &[]))
        .unwrap();
}

#[test]
fn binary_tail_refused_with_no_debug_writes_no_trace_and_by_default_adds_one_first_line_of_spec_3_13()
 {
    compare_no_debug_with_the_default_run(
        "tail_no_debug",
        &["tail", KEEPER_FLAG, NO_KEEPER].map(str::to_owned),
    )
    .unwrap();
}

#[cfg(feature = "relay")]
#[test]
fn binary_run_infrastructure_refused_for_want_of_a_certificate_with_no_debug_writes_no_trace_and_by_default_adds_one_first_line_of_spec_3_13()
 {
    compare_no_debug_with_the_default_run(
        "run_infrastructure_no_debug",
        &beside_the_keeper("run-infrastructure", &[RELAY_BIND_ADDRESS, RELAY_DOMAIN]),
    )
    .unwrap();
}

/// Requires a refusal that says how to get the absent network, after the trace files' announcement and alone.
fn assert_refused_with_the_commands_that_get_the_network(root: &Path, output: &Output) {
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(output.stdout, Vec::<u8>::new());
    let announcement = trace_files::announcement_of_one_run(&root.join(DATA_HOME));
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.starts_with(&announcement),
        "{announcement:?}: {stderr}"
    );
    assert_eq!(
        stderr.strip_prefix(&announcement).unwrap_or_default(),
        format!(
            "there is no network {ABSENT_NETWORK} here: `estafette network create {ABSENT_NETWORK}` makes it, `estafette network join '<invitation>'` joins one\n"
        )
    );
}

#[test]
fn binary_show_peers_on_a_network_without_configuration_is_refused_of_spec_3_13() {
    let root = common::scratch_root(SCRATCH_PREFIX, "show_peers_absent").unwrap();

    let output = run_binary(&root, &["show-peers", ABSENT_NETWORK]).unwrap();

    assert_refused_with_the_commands_that_get_the_network(&root, &output);
}

#[test]
fn binary_tail_on_a_network_without_configuration_is_refused_of_spec_3_13() {
    let root = common::scratch_root(SCRATCH_PREFIX, "tail_absent").unwrap();

    let output = run_binary(&root, &["tail", ABSENT_NETWORK]).unwrap();

    assert_refused_with_the_commands_that_get_the_network(&root, &output);
}

#[test]
fn binary_test_send_on_a_network_without_configuration_is_refused_of_spec_3_13() {
    let root = common::scratch_root(SCRATCH_PREFIX, "test_send_absent").unwrap();

    let output = run_binary(&root, &["test-send", ABSENT_NETWORK, HANDLE, BODY]).unwrap();

    assert_refused_with_the_commands_that_get_the_network(&root, &output);
}

#[test]
fn binary_show_peers_on_a_network_without_members_prints_nothing_and_exits_zero_of_spec_3_15() {
    let root = common::scratch_root(SCRATCH_PREFIX, "show_peers_empty").unwrap();
    create_network(&root, NETWORK);

    let output = run_binary(&root, &beside_the_keeper("show-peers", &[])).unwrap();

    assert_eq!(output.status.code(), Some(0));
    assert_eq!(output.stdout, Vec::<u8>::new());
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        trace_files::announcement_of_one_run(&root.join(DATA_HOME))
    );
}

#[test]
fn binary_tail_runs_until_interrupted_then_exits_zero_of_spec_3_13() {
    let root = common::scratch_root(SCRATCH_PREFIX, "tail_interrupted").unwrap();
    create_network(&root, NETWORK);
    let mut tail = binary(&root)
        .args(beside_the_keeper("tail", &[]))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut errors = BufReader::new(tail.stderr.take().unwrap());

    ended_when_the_wait_fails(&mut tail, || {
        wait_for_the_node_start_snapshot(&root, &mut errors)
    })
    .unwrap();
    assert!(tail.try_wait().unwrap().is_none());
    let tail_id = tail.id();
    ended_when_the_wait_fails(&mut tail, || signal_process(INTERRUPT_SIGNAL_FLAG, tail_id))
        .unwrap();
    let output = wait_with_output_within(tail, COMMAND_ENDS_WITHIN).unwrap();

    assert_eq!(output.status.code(), Some(0));
    assert_eq!(output.stdout, Vec::<u8>::new());
}

#[test]
fn binary_test_send_creates_the_operator_card_and_reports_an_unknown_handle_of_spec_3_13() {
    let root = short_scratch_root("test_send").unwrap();
    create_network(&root, NETWORK);

    let output = run_binary(&root, &beside_the_keeper("test-send", &[HANDLE, BODY])).unwrap();

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(output.stdout, Vec::<u8>::new());
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        format!(
            "{}{}",
            trace_files::announcement_of_one_run(&root.join(DATA_HOME)),
            nobody_has_that_name()
        )
    );
    assert!(type_to_the_keeper(&root, &["list"]).starts_with("operator\t"));
    remove_scratch::remove_scratch(&root).unwrap();
}

#[test]
fn binary_test_send_names_the_listing_command_with_its_own_cards_directory_of_spec_3_13() {
    let root = short_scratch_root("send_cards_dir").unwrap();
    create_network(&root, NETWORK);
    let cards_directory = root.join("ana's cards");

    let output = run_binary(
        &root,
        &[
            "test-send",
            NETWORK,
            HANDLE,
            BODY,
            "--cards-dir",
            cards_directory.to_str().unwrap(),
        ],
    )
    .unwrap();

    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        format!(
            "{}the message was not delivered: No present member has that name, so nothing was sent. `estafette show-peers lab --cards-dir '{}/ana'\\''s cards'` lists who is in the network now.\n",
            trace_files::announcement_of_one_run(&root.join(DATA_HOME)),
            root.display()
        )
    );
    remove_scratch::remove_scratch(&root).unwrap();
}

#[test]
fn binary_every_command_that_looks_for_sessions_says_once_that_the_cards_could_not_be_read() {
    let root = short_scratch_root("unlistable").unwrap();
    create_network(&root, NETWORK);
    run_binary(&root, &["test-send", NETWORK, HANDLE, BODY]).unwrap();
    let cards = root.join(DATA_HOME).join("estafette/cards").join(NETWORK);
    std::fs::set_permissions(&cards, Permissions::from_mode(UNLISTABLE_DIRECTORY_MODE)).unwrap();

    let said: Vec<String> = [
        &["show-peers", NETWORK, NO_DEBUG][..],
        &["doctor", NETWORK, NO_DEBUG],
        &["test-send", NETWORK, HANDLE, BODY, NO_DEBUG],
    ]
    .iter()
    .map(|command| String::from_utf8(run_binary(&root, command).unwrap().stderr).unwrap())
    .collect();

    let unread = format!(
        "the members kept here could not be read, and none were read before, so no session of this machine is looked for: the card registry at {} could not be read: {}\n",
        cards.display(),
        io::Error::from_raw_os_error(PERMISSION_DENIED)
    );
    assert_eq!(
        said,
        [
            unread.clone(),
            unread.clone(),
            format!(
                "{unread}the message was not delivered: No present member has that name, so nothing was sent. `estafette show-peers lab` lists who is in the network now.\n"
            )
        ]
    );
    std::fs::set_permissions(&cards, Permissions::from_mode(OWNER_ONLY_DIRECTORY_MODE)).unwrap();
    remove_scratch::remove_scratch(&root).unwrap();
}

#[test]
fn binary_no_command_that_looks_for_sessions_tells_of_unread_cards_where_the_way_to_them_cannot_be_entered()
 {
    let root = short_scratch_root("unenterable").unwrap();
    create_network(&root, NETWORK);
    run_binary(&root, &["test-send", NETWORK, HANDLE, BODY]).unwrap();
    let on_the_way = root.join(DATA_HOME).join("estafette/cards");
    std::fs::set_permissions(
        &on_the_way,
        Permissions::from_mode(UNENTERABLE_DIRECTORY_MODE),
    )
    .unwrap();

    let said: Vec<String> = [
        &["show-peers", NETWORK, NO_DEBUG][..],
        &["doctor", NETWORK, NO_DEBUG],
        &["test-send", NETWORK, HANDLE, BODY, NO_DEBUG],
    ]
    .iter()
    .map(|command| String::from_utf8(run_binary(&root, command).unwrap().stderr).unwrap())
    .collect();
    std::fs::set_permissions(
        &on_the_way,
        Permissions::from_mode(OWNER_ONLY_DIRECTORY_MODE),
    )
    .unwrap();

    let cards_of_the_network = on_the_way.join(NETWORK);
    assert_eq!(
        said,
        [
            String::new(),
            String::new(),
            format!(
                "cannot create {}: {}; open {} to the user of this session; or give the cards another directory through ESTAFETTE_CARDS_DIR\n",
                cards_of_the_network.display(),
                io::Error::from_raw_os_error(PERMISSION_DENIED),
                on_the_way.display()
            )
        ]
    );
    remove_scratch::remove_scratch(&root).unwrap();
}

#[test]
fn binary_test_send_refuses_an_operator_card_of_another_network_as_the_cards_command_does_of_spec_3_13()
 {
    let root = short_scratch_root("test_send_card_of_another_network").unwrap();
    create_network(&root, NETWORK);
    let cards_directory = root.join("cards");
    let cards_directory_argument = cards_directory.display().to_string();
    let created = run_binary(
        &root,
        &[
            "create-card",
            NETWORK,
            "operator",
            "--cards-dir",
            &cards_directory_argument,
        ],
    )
    .unwrap();
    assert_eq!(created.status.code(), Some(0));
    let card_file = cards_directory.join(NETWORK).join("operator.yaml");
    let mut card_text = std::fs::read_to_string(&card_file).unwrap();
    card_text.push_str("network: another\n");
    std::fs::write(&card_file, card_text).unwrap();

    let output = run_binary(
        &root,
        &[
            "test-send",
            NETWORK,
            HANDLE,
            BODY,
            "--cards-dir",
            &cards_directory_argument,
        ],
    )
    .unwrap();

    assert_eq!(output.status.code(), Some(1));
    let message = String::from_utf8(output.stderr).unwrap();
    assert!(
        message.contains(&format!("{} is not usable here: ", card_file.display())),
        "{message}"
    );
    remove_scratch::remove_scratch(&root).unwrap();
}

#[test]
fn binary_test_send_names_a_cards_directory_it_cannot_create_as_the_cards_command_does_of_spec_3_13()
 {
    let root = short_scratch_root("test_send_cards_directory_blocked").unwrap();
    create_network(&root, NETWORK);
    let unwritable = root.join("unwritable");
    std::fs::create_dir(&unwritable).unwrap();
    std::fs::set_permissions(
        &unwritable,
        Permissions::from_mode(READ_AND_SEARCH_ONLY_MODE),
    )
    .unwrap();
    let cards_directory = unwritable.join("cards");
    let cards_directory_argument = cards_directory.display().to_string();

    let output = run_binary(
        &root,
        &[
            "test-send",
            NETWORK,
            HANDLE,
            BODY,
            "--cards-dir",
            &cards_directory_argument,
        ],
    );
    std::fs::set_permissions(
        &unwritable,
        Permissions::from_mode(OWNER_ONLY_DIRECTORY_MODE),
    )
    .unwrap();
    let output = output.unwrap();

    assert_eq!(output.status.code(), Some(1));
    let message = String::from_utf8(output.stderr).unwrap();
    assert!(
        message.contains(&format!(
            "cannot create {}: ",
            cards_directory.join(NETWORK).display()
        )),
        "{message}"
    );
    remove_scratch::remove_scratch(&root).unwrap();
}

/// Runs the wait, and when it fails, by an error or a panic, kills and reaps the command before the failure leaves the test.
fn ended_when_the_wait_fails(
    command: &mut Child,
    wait: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let waited = panic::catch_unwind(AssertUnwindSafe(wait));
    if !matches!(waited, Ok(Ok(()))) {
        drop(command.kill());
        drop(command.wait());
    }
    waited.unwrap_or_else(|failure| panic::resume_unwind(failure))
}

/// Reads the first line the command writes on standard error and requires it to be the announcement naming its trace files, which exist once it is written (spec/observability.md decision 3).
fn read_the_announcement(root: &Path, errors: &mut dyn BufRead) -> io::Result<()> {
    let mut announcement = String::new();
    errors.read_line(&mut announcement)?;
    let expected = trace_files::announcement_of_one_run(&root.join(DATA_HOME));
    require(
        announcement == expected,
        &format!("the first line {announcement:?} is not the announcement {expected:?}"),
    )
}

/// Waits until the command records in its events file the counters snapshot of its node's start, the event that says its node runs (spec/observability.md decision 9).
fn wait_for_the_node_start_snapshot(root: &Path, errors: &mut dyn BufRead) -> io::Result<()> {
    read_the_announcement(root, errors)?;
    MemberEvents::new(
        COMMAND_LABEL,
        &trace_files::traces_directory(&root.join(DATA_HOME)),
    )
    .wait_until(
        &format!("{COUNTERS_EVENT} of its node's {NODE_START_MOMENT}"),
        NODE_RUNS_WITHIN,
        |lines| {
            lines
                .iter()
                .any(|line| is_counters_snapshot_of_moment(line, NODE_START_MOMENT))
                .then_some(())
        },
    );
    Ok(())
}

/// Makes a network with a host that nobody runs under the root, and gives the line that hands it over.
fn invitation_to_a_network_with_a_host(root: &Path) -> String {
    create_network(root, NETWORK);
    type_to_the_keeper(root, &["network", "prepare-host", NETWORK, HOST_DOMAIN]);
    type_to_the_keeper(root, &["network", "show-invitation", NETWORK])
}

/// Starts the command handed a fresh network, sends it SIGINT once `node_runs` returns, and says how it ended, its own status when it ended first, none when it outlived the bound.
fn status_after_sigint(
    test_name: &str,
    arguments: &[&str],
    node_runs: fn(&Path, &mut dyn BufRead) -> io::Result<()>,
) -> io::Result<Option<ExitStatus>> {
    let scratch = ScratchRemovedOnDrop {
        path: short_scratch_root(test_name)?,
    };
    let root = scratch.path.as_path();
    let mut command = binary(root)
        .args(arguments)
        .env(
            Variable::Invitation.name(),
            invitation_to_a_network_with_a_host(root),
        )
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut errors = BufReader::new(
        command
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("the command's standard error is not piped"))?,
    );
    ended_when_the_wait_fails(&mut command, || node_runs(root, &mut errors))?;
    if let Some(ended_first) = command.try_wait()? {
        return Ok(Some(ended_first));
    }
    let command_id = command.id();
    ended_when_the_wait_fails(&mut command, || {
        signal_process(INTERRUPT_SIGNAL_FLAG, command_id)
    })?;
    let ended = reaped_within(command, INTERRUPTED_COMMAND_ENDS_WITHIN)?;
    drop(errors);
    Ok(ended)
}

#[test]
fn binary_test_send_interrupted_by_sigint_ends_at_once_by_that_signal_of_spec_3_13() {
    let ended = status_after_sigint(
        "test_send_sigint",
        &["test-send", NETWORK, HANDLE, BODY],
        wait_for_the_node_start_snapshot,
    )
    .unwrap();

    assert_eq!(
        ended.map(|status| status.signal()),
        Some(Some(SIGINT_NUMBER)),
        "the command did not end by SIGINT within {INTERRUPTED_COMMAND_ENDS_WITHIN:?} of it: {ended:?}"
    );
}

#[test]
fn binary_doctor_interrupted_by_sigint_ends_at_once_by_that_signal_of_spec_3_13() {
    let ended = status_after_sigint(
        "doctor_sigint",
        &["doctor"],
        wait_for_the_node_start_snapshot,
    )
    .unwrap();

    assert_eq!(
        ended.map(|status| status.signal()),
        Some(Some(SIGINT_NUMBER)),
        "the command did not end by SIGINT within {INTERRUPTED_COMMAND_ENDS_WITHIN:?} of it: {ended:?}"
    );
}

#[test]
fn binary_doctor_whose_report_cannot_be_written_says_so_and_ends_as_a_failure_of_spec_3_13() {
    let scratch = ScratchRemovedOnDrop {
        path: short_scratch_root("doctor_unwritten").unwrap(),
    };
    create_network(&scratch.path, NETWORK);
    let (closed_reader, standard_output) = io::pipe().unwrap();
    drop(closed_reader);

    let doctor = binary(&scratch.path)
        .args(beside_the_keeper("doctor", &[NO_DEBUG]))
        .stdin(Stdio::null())
        .stdout(standard_output)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let unwritten = wait_with_output_within(doctor, COMMAND_ENDS_WITHIN).unwrap();

    assert_eq!(unwritten.status.code(), Some(FAILURE_CODE), "{unwritten:?}");
    let said = String::from_utf8(unwritten.stderr).unwrap();
    assert_eq!(said, "cannot write the result: Broken pipe (os error 32)\n");
}

/// The event the server records for each client its inbox socket accepts (spec/observability.md decision 9).
const CLIENT_CONNECTED_EVENT: &str = "inbox.client_connected";
/// The event the server records when a card is claimed (spec/observability.md decision 9).
const CLAIMED_EVENT: &str = "process.claimed";
/// How long the server may take to bind its inbox socket once it starts.
const INBOX_SOCKET_BOUND_WITHIN: Duration = Duration::from_secs(10);
/// How long a server with no card claimed may take to end once its standard input ends.
const UNCLAIMED_SERVER_ENDS_WITHIN: Duration = Duration::from_secs(10);

/// The inbox socket of the process, `<runtime>/estafette-<user>/<pid>.sock`, under a scratch root the current user owns (spec 3.3).
fn inbox_socket_of(root: &Path, process_id: u32) -> io::Result<PathBuf> {
    Ok(runtime_directory_of(root)?.join(format!("{process_id}.sock")))
}

/// Connects to the socket as soon as it listens, the thread yielding between two tries and never sleeping, failing with the socket and the bound when it never does.
fn connect_once_listening(socket: &Path, within: Duration) -> io::Result<UnixStream> {
    let tried = Instant::now();
    loop {
        match UnixStream::connect(socket) {
            Ok(client) => return Ok(client),
            Err(failure) if tried.elapsed() >= within => {
                return Err(io::Error::other(format!(
                    "nothing listened on {} within {within:?}: {failure}",
                    socket.display()
                )));
            }
            Err(_) => std::thread::yield_now(),
        }
    }
}

#[test]
fn binary_mcp_inbox_socket_accepts_a_client_before_any_card_is_claimed_of_spec_3_11() {
    let scratch = ScratchRemovedOnDrop {
        path: short_scratch_root("mcp_inbox_before_join").unwrap(),
    };
    let root = scratch.path.as_path();
    create_network(root, NETWORK);
    let mut server = binary(root)
        .args(beside_the_keeper("mcp", &[]))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut errors = BufReader::new(server.stderr.take().unwrap());
    let socket = inbox_socket_of(root, server.id()).unwrap();
    let mut events_when_connected = Vec::new();

    ended_when_the_wait_fails(&mut server, || {
        read_the_announcement(root, &mut errors)?;
        let mut client = connect_once_listening(&socket, INBOX_SOCKET_BOUND_WITHIN)?;
        client.write_all(SPEC_SINCE_EVERY_FRAME.as_bytes())?;
        events_when_connected = MemberEvents::new(
            COMMAND_LABEL,
            &trace_files::traces_directory(&root.join(DATA_HOME)),
        )
        .wait_until(CLIENT_CONNECTED_EVENT, NODE_RUNS_WITHIN, |lines| {
            lines
                .iter()
                .any(|line| line.event == CLIENT_CONNECTED_EVENT)
                .then(|| lines.into_iter().map(|line| line.event).collect())
        });
        Ok(())
    })
    .unwrap();
    drop(server.stdin.take());
    let ended = reaped_within(server, UNCLAIMED_SERVER_ENDS_WITHIN).unwrap();

    assert!(
        !events_when_connected.contains(&CLAIMED_EVENT.to_owned()),
        "{events_when_connected:?}"
    );
    assert_eq!(ended.map(|status| status.code()), Some(Some(0)));
}

/// A directory of the scratch root holding a `ps` of the script and the mode.
fn directory_holding_ps(root: &Path, name: &str, script: &str, mode: u32) -> io::Result<PathBuf> {
    let directory = root.join(name);
    std::fs::create_dir(&directory)?;
    std::fs::write(directory.join("ps"), script)?;
    std::fs::set_permissions(directory.join("ps"), Permissions::from_mode(mode))?;
    Ok(directory)
}

#[test]
fn binary_mcp_starts_where_a_killed_session_left_its_socket_and_the_process_table_does_not_tell() {
    let scratch = ScratchRemovedOnDrop {
        path: short_scratch_root("mcp_no_ps").unwrap(),
    };
    let root = scratch.path.as_path();
    create_network(root, NETWORK);
    let empty = root.join("empty");
    std::fs::create_dir(&empty).unwrap();
    let unsearchable = root.join("unsearchable");
    std::fs::create_dir(&unsearchable).unwrap();
    let plain_file = root.join("plain-file");
    std::fs::write(&plain_file, "").unwrap();
    let not_runnable = directory_holding_ps(root, "not-runnable", "", NOT_EXECUTABLE_MODE).unwrap();
    let ends_badly =
        directory_holding_ps(root, "ends-badly", PS_THAT_ENDS_BADLY, EXECUTABLE_MODE).unwrap();
    let left_behind = inbox_socket_of(root, PROCESS_ID_NOBODY_HAS).unwrap();
    std::fs::set_permissions(&unsearchable, Permissions::from_mode(UNSEARCHABLE_MODE)).unwrap();

    let starts = [
        vec![&empty],
        vec![&unsearchable, &empty],
        vec![&empty, &plain_file],
        vec![&not_runnable],
        vec![&ends_badly],
    ]
    .map(|path| {
        drop(UnixListener::bind(&left_behind).unwrap());
        let served = binary(root)
            .env("PATH", std::env::join_paths(&path).unwrap())
            .args(beside_the_keeper("mcp", &[NO_DEBUG]))
            .stdin(Stdio::null())
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();
        let removed = !left_behind.exists();
        drop(std::fs::remove_file(&left_behind));
        (path, served, removed)
    });

    std::fs::set_permissions(
        &unsearchable,
        Permissions::from_mode(OWNER_ONLY_DIRECTORY_MODE),
    )
    .unwrap();
    for (path, served, removed) in starts {
        assert_eq!(served.status.code(), Some(0), "{path:?}: {served:?}");
        assert!(removed, "{path:?}: the dead socket stands");
    }
}

/// What a `ps` that `estafette mcp` starts, found by `search_path_to_ps`, wrote into `told_file`, the session being run by the command that `started` makes of its own.
fn told_by_what_mcp_starts(
    test_name: &str,
    search_path_to_ps: impl FnOnce(&Path) -> io::Result<OsString>,
    told_file: &str,
    started: impl FnOnce(&Command) -> Command,
) -> io::Result<String> {
    let scratch = ScratchRemovedOnDrop {
        path: short_scratch_root(test_name)?,
    };
    let root = scratch.path.as_path();
    create_network(root, NETWORK);
    let search_path = search_path_to_ps(root)?;
    drop(UnixListener::bind(inbox_socket_of(
        root,
        PROCESS_ID_NOBODY_HAS,
    )?)?);
    let mut session = binary(root);
    session
        .env("PATH", search_path)
        .args(beside_the_keeper("mcp", &[NO_DEBUG]));

    let served = started(&session).output_within(COMMAND_ENDS_WITHIN)?;

    require(served.status.success(), &format!("{served:?}"))?;
    let told = std::fs::read_to_string(root.join(told_file))?;
    Ok(told.trim_end().to_owned())
}

/// The soft and the hard limit of open files of what `estafette mcp` starts, the session being run by the command that `started` makes of its own.
fn open_file_limit_of_what_mcp_starts(
    test_name: &str,
    started: impl FnOnce(&Command) -> Command,
) -> io::Result<String> {
    let telling_ps = |root: &Path| {
        let script = format!(
            "#!/bin/sh\necho \"$(ulimit -S -n) $(ulimit -H -n)\" >\"${{0%/*}}/../{OPEN_FILE_LIMIT_TOLD_FILE}\"\n"
        );
        directory_holding_ps(
            root,
            OPEN_FILE_TELLING_PS_DIRECTORY,
            &script,
            EXECUTABLE_MODE,
        )
        .map(OsString::from)
    };
    told_by_what_mcp_starts(test_name, telling_ps, OPEN_FILE_LIMIT_TOLD_FILE, started)
}

#[test]
fn binary_mcp_runs_under_a_core_limit_with_which_a_crash_writes_none_of_its_memory() {
    let told = told_by_what_mcp_starts(
        "mcp_core_limit",
        search_path_to_a_telling_ps,
        CORE_LIMIT_TOLD_FILE,
        |session| under_core_limit(RAISED_CORE_LIMIT, session),
    )
    .unwrap();

    assert_eq!(told, CORE_LIMIT_WITHOUT_A_DUMP);
}

#[test]
fn binary_mcp_started_with_few_open_files_runs_with_enough_for_a_long_session() {
    let told = open_file_limit_of_what_mcp_starts("mcp_few_files", |session| {
        under_ulimit(SOFT_OPEN_FILE_LIMIT, FEW_OPEN_FILES, session)
    })
    .unwrap();

    let soft = told.split(' ').next().unwrap();
    assert_eq!(
        soft,
        OPEN_FILES_ENOUGH_FOR_A_LONG_SESSION.to_string(),
        "{told}"
    );
}

#[test]
fn binary_mcp_raises_its_limit_of_open_files_no_further_than_the_hard_one() {
    let told = open_file_limit_of_what_mcp_starts("mcp_hard_files", |session| {
        let few = under_ulimit(SOFT_OPEN_FILE_LIMIT, FEW_OPEN_FILES, session);
        under_ulimit(BOTH_OPEN_FILE_LIMITS, HARD_LIMIT_BELOW_ENOUGH, &few)
    })
    .unwrap();

    assert_eq!(
        told,
        format!("{HARD_LIMIT_BELOW_ENOUGH} {HARD_LIMIT_BELOW_ENOUGH}")
    );
}

#[test]
fn binary_mcp_keeps_a_limit_of_open_files_above_what_a_long_session_needs() {
    let told = open_file_limit_of_what_mcp_starts("mcp_many_files", |session| {
        let many = under_ulimit(SOFT_OPEN_FILE_LIMIT, SOFT_LIMIT_ABOVE_ENOUGH, session);
        under_ulimit(BOTH_OPEN_FILE_LIMITS, HARD_LIMIT_ABOVE_ENOUGH, &many)
    })
    .unwrap();

    assert_eq!(
        told,
        format!("{SOFT_LIMIT_ABOVE_ENOUGH} {HARD_LIMIT_ABOVE_ENOUGH}")
    );
}

/// The exit code of the command, its standard output and its standard error.
fn ending_of(command: &mut Command) -> io::Result<(Option<i32>, String, String)> {
    let ended = command.output_within(COMMAND_ENDS_WITHIN)?;
    Ok((
        ended.status.code(),
        String::from_utf8_lossy(&ended.stdout).into_owned(),
        String::from_utf8_lossy(&ended.stderr).into_owned(),
    ))
}

/// The ending of a program that was asked its version, told it alone and ended well.
fn ending_with_the_version_alone() -> (Option<i32>, String, String) {
    let version = format!("estafette {}\n", env!("CARGO_PKG_VERSION"));
    (Some(0), version, String::new())
}

#[test]
fn binary_a_core_limit_it_may_not_raise_ends_no_command_and_adds_no_line() {
    let mut version = Command::new(BINARY);
    version.env_clear().arg("--version");

    let ending = ending_of(&mut under_core_limit(UNRAISABLE_CORE_LIMIT, &version)).unwrap();

    assert_eq!(ending, ending_with_the_version_alone());
}

#[cfg(target_os = "macos")]
#[test]
fn binary_a_limit_of_open_files_the_system_will_not_tell_or_set_ends_no_command_and_adds_no_line() {
    for profile in PROFILES_THAT_REFUSE_A_LIMIT_CALL {
        let mut version = Command::new(SANDBOX_EXECUTABLE);
        version
            .env_clear()
            .args([SANDBOX_PROFILE_FLAG, profile, BINARY, "--version"]);

        let ending = ending_of(&mut version).unwrap();

        assert_eq!(ending, ending_with_the_version_alone(), "{profile}");
    }
}

#[test]
fn binary_mcp_leaves_a_listening_socket_of_a_process_its_table_does_not_hold() {
    let scratch = ScratchRemovedOnDrop {
        path: short_scratch_root("mcp_neighbor").unwrap(),
    };
    let root = scratch.path.as_path();
    create_network(root, NETWORK);
    let neighbor = inbox_socket_of(root, PROCESS_ID_NOBODY_HAS).unwrap();
    let _listening = UnixListener::bind(&neighbor).unwrap();

    let served = binary(root)
        .args(beside_the_keeper("mcp", &[NO_DEBUG]))
        .stdin(Stdio::null())
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();

    assert_eq!(served.status.code(), Some(0), "{served:?}");
    UnixStream::connect(&neighbor).unwrap();
}

#[test]
fn binary_mcp_takes_no_place_of_a_session_listening_under_its_socket_name_and_tells_its_agent() {
    let scratch = ScratchRemovedOnDrop {
        path: short_scratch_root("mcp_twin").unwrap(),
    };
    let root = scratch.path.as_path();
    create_network(root, NETWORK);
    let mut waiting = program_under(root, "sh");
    waiting
        .args(["-c", RUN_AFTER_ONE_LINE, BINARY])
        .args(beside_the_keeper("mcp", &[NO_DEBUG]));
    let mut session = Session::start(&mut waiting, root.join("session.stderr"));
    let name = inbox_socket_of(root, session.child.id()).unwrap();
    let other = UnixListener::bind(&name).unwrap();
    writeln!(session.requests.as_mut().unwrap(), "go").unwrap();

    session.shake_hands();
    let told = session.call("join", &json!({"name": "anna"}));

    assert_eq!(
        told,
        json!({
            "code": "unreachable",
            "message": format!(
                "This session did not join: another process listens on {}, so this session would take its place: containers that share the runtime directory {} can name their sockets alike, so give each its own through XDG_RUNTIME_DIR.",
                name.display(),
                name.parent().unwrap().display()
            )
        })
    );
    other.set_nonblocking(true).unwrap();
    UnixStream::connect(&name).unwrap();
    other.accept().unwrap();
}

#[test]
fn binary_help_describes_each_observer_command_and_leaves_the_program_description_alone_of_spec_3_13()
 {
    let root = common::scratch_root(SCRATCH_PREFIX, "help").unwrap();

    let help = run_binary(&root, &["--help"]).unwrap();
    let tail_help = run_binary(&root, &["tail", "--help"]).unwrap();

    let help_text = String::from_utf8_lossy(&help.stdout).into_owned();
    let described = |name: &str, words: &str| {
        help_text
            .lines()
            .any(|line| line.trim_start().starts_with(name) && line.contains(words))
    };
    assert!(described(
        "show-peers",
        "List who is in the network: a line each with name, status, whether messages appear by themselves, and what the member says of itself, its description among it, as JSON. Takes a few seconds, prints nothing when nobody was seen, and refuses a network that has no file here and no invitation; with `--keeper` the network is the one that the invitation in `ESTAFETTE_INVITATION` names, else the keeper's, who makes `local` where it keeps none"
    ));
    assert!(described("tail", "print each gossip payload"));
    assert!(described(
        "test-send",
        "Send one test message to a member, from the card `operator`, which is made when missing, here or by the keeper, and print a line with the message's id once it is delivered. Refuses a card `operator` that another process holds, and a network that has no file here and no invitation; with `--keeper` the network is the one that the invitation in `ESTAFETTE_INVITATION` names, else the keeper's, who makes `local` where it keeps none"
    ));
    assert!(!help_text.contains("The operator commands"));
    assert!(
        String::from_utf8_lossy(&tail_help.stdout).contains("The network whose gossip to print")
    );
}
