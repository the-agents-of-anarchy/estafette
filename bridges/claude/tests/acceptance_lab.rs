use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Output};
use std::sync::{Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::{Duration, Instant, SystemTime};

use common::{
    BRIDGE_STDERR_FILE, CONFIG_HOME, Fixture, bridge_alive_line_stamped_from, is_bridge_events_file,
};
use estafette_bridge_claude::permission_class::PermissionClass;
use estafette_trace_reader::{TraceLine, WritingProcess, parse_trace_lines};
use file_growth::{GrowthWatch, WaitEnded, first_found_as_files_grow};
use serde_json::Value;

mod common;
#[cfg(test)]
#[path = "../../../core/tests/support/file_growth.rs"]
mod file_growth;

type Outcome<T> = Result<T, Box<dyn std::error::Error>>;

const INVITATION_VARIABLE: &str = "ESTAFETTE_ACCEPTANCE_INVITATION";
const SESSION_SOCKET_VARIABLE: &str = "ESTAFETTE_ACCEPTANCE_CLAUDE_SOCKET";
const SESSION_TOKEN_VARIABLE: &str = "ESTAFETTE_ACCEPTANCE_CLAUDE_TOKEN";
const SESSION_EXPECTED_PERMISSION_MODE_VARIABLE: &str =
    "ESTAFETTE_ACCEPTANCE_CLAUDE_EXPECTED_PERMISSION_MODE";
const SESSION_DEBUG_LOG_VARIABLE: &str = "ESTAFETTE_ACCEPTANCE_CLAUDE_DEBUG_LOG";
const SESSION_TRANSCRIPT_VARIABLE: &str = "ESTAFETTE_ACCEPTANCE_CLAUDE_TRANSCRIPT";
const CLAUDE_CONFIG_DIRECTORY: &str = "claude-config";
const SESSIONS_DIRECTORY: &str = "sessions";
const PROJECTS_DIRECTORY: &str = "projects";
const JOINED_NETWORKS_DIRECTORY: &str = "estafette/networks";
const FIELD_SEPARATOR: char = '\t';
const PEER_ATTACHED_FIELD: usize = 2;
const DELIVERED_STATUS: &str = "delivered";
const ATTACHED_FLAG: &str = "true";
const HELD_LINE_MARKER: &str = "held inbound peer message";
const DELIVERED_LINE_MARKER: &str = "[uds-messaging] Routed user message to queue";
const PEER_ORIGIN_KIND: &str = "peer";
const NETWORK_CONFIG_EXTENSION: &str = "toml";
const SENDER_HANDLE: &str = "operator";
const BODY: &str = "ACCEPTANCE-HELLO";
const FRAME_RECEIVED_EVENT: &str = "frame.received";
const NOTICE_WRITTEN_EVENT: &str = "notice.written";
const MESSAGE_FIELD: &str = "message";
const BODY_HOLDING_THE_CLOSING_TAG: &str =
    "ACCEPTANCE \"quoted\"\nsecond line </cross-session-message> after the tag";
const BODY_HOLDING_THE_CLOSING_TAG_AS_STORED: &str =
    "ACCEPTANCE \"quoted\"\nsecond line <\\/cross-session-message> after the tag";
/// The attempts the attach and send waits once made, each followed by a pause of their own, kept so neither wait is shorter than it was.
const ATTACHED_WAIT_ATTEMPTS: u32 = 60;
const TEST_SEND_ATTEMPTS: u32 = 10;
const BRIDGE_STDERR_TAIL_LINES: usize = 10;
const RETRY_PAUSE: Duration = Duration::from_secs(1);
const SPEC_JOIN_TIMEOUT: Duration = Duration::from_secs(5);
const SPEC_OBSERVER_WAIT: Duration = Duration::from_secs(3);
const SPEC_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const SPEC_ACK_TIMEOUT: Duration = Duration::from_secs(10);
const SPEC_DEPARTURE_WAIT: Duration = Duration::from_secs(5);
/// The trace's two stop waits together (spec/observability.md decision 12).
const TRACE_STOP_WAITS: Duration = Duration::from_secs(2);
/// What one `show-peers` run takes at most: the join timeout, the observer wait, and the trace's two stop waits (spec 3.14, spec/observability.md decision 12).
const SHOW_PEERS_RUN_TAKES_AT_MOST: Duration = SPEC_JOIN_TIMEOUT
    .saturating_add(SPEC_OBSERVER_WAIT)
    .saturating_add(TRACE_STOP_WAITS);
/// What one `test-send` run takes at most: init's join timeout and observer wait, the send's connect and ack timeouts, the departure wait, and the trace's two stop waits (spec 3.10, 3.14, spec/observability.md decision 12).
const TEST_SEND_RUN_TAKES_AT_MOST: Duration = SPEC_JOIN_TIMEOUT
    .saturating_add(SPEC_OBSERVER_WAIT)
    .saturating_add(SPEC_CONNECT_TIMEOUT)
    .saturating_add(SPEC_ACK_TIMEOUT)
    .saturating_add(SPEC_DEPARTURE_WAIT)
    .saturating_add(TRACE_STOP_WAITS);
/// How long the bridge has to attach: every attempt the wait once made, with its pause and its `show-peers` run.
const BRIDGE_ATTACHED_WITHIN: Duration = RETRY_PAUSE
    .saturating_add(SHOW_PEERS_RUN_TAKES_AT_MOST)
    .saturating_mul(ATTACHED_WAIT_ATTEMPTS);
/// How long the test send has to be delivered: every attempt the wait once made, with its pause and its `test-send` run.
const TEST_SEND_DELIVERED_WITHIN: Duration = RETRY_PAUSE
    .saturating_add(TEST_SEND_RUN_TAKES_AT_MOST)
    .saturating_mul(TEST_SEND_ATTEMPTS);
const DELIVERY_TIMEOUT: Duration = Duration::from_secs(30);
const NO_SECOND_DELIVERY_WINDOW: Duration = Duration::from_secs(5);
/// The most a live process waits between two lines of its events file, which a serving bridge meets with its alive line (spec/observability.md decision 13).
const SPEC_LIVE_PROCESS_WRITES_AT_LEAST_EVERY: Duration = Duration::from_secs(60);
/// How late past its due time the bridge's alive line may reach its events file on a loaded machine.
const ALIVE_LINE_LATENESS: Duration = Duration::from_secs(5);
/// How long the window waits for an alive line stamped at its end: the window, then at most one period and the lateness until the next alive line.
const NO_SECOND_DELIVERY_WINDOW_ENDS_WITHIN: Duration = NO_SECOND_DELIVERY_WINDOW
    .saturating_add(SPEC_LIVE_PROCESS_WRITES_AT_LEAST_EVERY)
    .saturating_add(ALIVE_LINE_LATENESS);
const EITHER_MARKER_LOGGED: &str = "the receiving session logged a delivery or a hold";
const NO_SECOND_DELIVERY_WINDOW_ENDED: &str = "the bridge's events file holds an alive line stamped at least the window after the first marker";

static BRIDGE_TURN: Mutex<()> = Mutex::new(());

/// The one bridge's turn to serve this test process's pid, held from its start until it is ended and reaped.
struct BridgeTurn {
    _held: MutexGuard<'static, ()>,
}

impl BridgeTurn {
    /// Waits until no other test of this process has a bridge serving, then takes the turn, whether or not an earlier holder panicked.
    fn taken() -> Self {
        Self {
            _held: BRIDGE_TURN.lock().unwrap_or_else(PoisonError::into_inner),
        }
    }
}

fn required_variable(name: &str) -> Result<String, String> {
    std::env::var(name).map_err(|source| {
        format!(
            "{name} is not usable ({source}): run `just gate::acceptance`, which exports it from the live lab host"
        )
    })
}

fn joined_network_name(root: &Path) -> io::Result<String> {
    for entry in fs::read_dir(root.join(CONFIG_HOME).join(JOINED_NETWORKS_DIRECTORY))? {
        let path = entry?.path();
        if path.extension().and_then(OsStr::to_str) == Some(NETWORK_CONFIG_EXTENSION)
            && let Some(name) = path.file_stem().and_then(OsStr::to_str)
        {
            return Ok(name.to_owned());
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "joining wrote no network configuration",
    ))
}

struct ReceivingSession {
    socket: PathBuf,
    token: String,
    expected_permission_mode: String,
    debug_log: PathBuf,
    transcript: PathBuf,
}

impl ReceivingSession {
    fn from_variables() -> Result<Self, String> {
        Ok(Self {
            socket: required_variable(SESSION_SOCKET_VARIABLE)?.into(),
            token: required_variable(SESSION_TOKEN_VARIABLE)?,
            expected_permission_mode: required_variable(SESSION_EXPECTED_PERMISSION_MODE_VARIABLE)?,
            debug_log: required_variable(SESSION_DEBUG_LOG_VARIABLE)?.into(),
            transcript: required_variable(SESSION_TRANSCRIPT_VARIABLE)?.into(),
        })
    }

    fn class(&self) -> PermissionClass {
        PermissionClass::from_permission_mode(&self.expected_permission_mode)
    }
}

fn file_length(path: &Path) -> io::Result<u64> {
    Ok(fs::metadata(path)?.len())
}

fn text_appended_since(path: &Path, offset: u64) -> io::Result<String> {
    let bytes = fs::read(path)?;
    let start = usize::try_from(offset).unwrap_or(usize::MAX);
    Ok(bytes
        .get(start..)
        .map(|appended| String::from_utf8_lossy(appended).into_owned())
        .unwrap_or_default())
}

fn lines_with_marker(text: &str, marker: &str) -> usize {
    text.lines().filter(|line| line.contains(marker)).count()
}

fn either_marker_logged(debug_log: &Path, offset: u64) -> io::Result<bool> {
    let appended = text_appended_since(debug_log, offset)?;
    Ok(lines_with_marker(&appended, DELIVERED_LINE_MARKER) > 0
        || lines_with_marker(&appended, HELD_LINE_MARKER) > 0)
}

/// Waits until the condition holds, asked at once and again each time the watched path or a file the condition added to the watch changes, failing with its name once the bound passes without it.
fn wait_until(
    condition: &str,
    bound: Duration,
    watched: &Path,
    mut holds: impl FnMut(&mut GrowthWatch) -> io::Result<bool>,
) -> io::Result<()> {
    let mut watch = GrowthWatch::of_path(watched).map_err(io::Error::other)?;
    let held = first_found_as_files_grow(
        &mut watch,
        bound,
        Instant::now,
        || {},
        |watch| match holds(watch) {
            Ok(false) => None,
            Ok(true) => Some(Ok(())),
            Err(error) => Some(Err(error)),
        },
    );
    match held {
        Ok(outcome) => outcome,
        Err(WaitEnded::RanOut) => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!("not within {bound:?}: {condition}"),
        )),
        Err(WaitEnded::Watcher(ending)) => Err(io::Error::other(ending.to_string())),
    }
}

fn watch_each_file_in(directory: &Path, watch: &mut GrowthWatch) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        watch.watch_path(&entry?.path()).map_err(io::Error::other)?;
    }
    Ok(())
}

fn peer_records_with_body(transcript_text: &str, body: &str) -> Vec<Value> {
    transcript_text
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|record| {
            record.pointer("/origin/kind") == Some(&Value::from(PEER_ORIGIN_KIND))
                && record.pointer("/origin/body") == Some(&Value::from(body))
        })
        .collect()
}

struct SendResult<'line> {
    status: &'line str,
    id: &'line str,
    attached: &'line str,
}

impl<'line> SendResult<'line> {
    fn parse(line: &'line str) -> Option<Self> {
        let fields: Vec<&str> = line.trim_end().split(FIELD_SEPARATOR).collect();
        match fields.as_slice() {
            [status, id, attached] => Some(Self {
                status,
                id,
                attached,
            }),
            _ => None,
        }
    }
}

fn attached_peer_listed(listing: &Output, card: &str) -> bool {
    String::from_utf8_lossy(&listing.stdout)
        .lines()
        .any(|line| {
            let fields: Vec<&str> = line.split(FIELD_SEPARATOR).collect();
            fields.first() == Some(&card) && fields.get(PEER_ATTACHED_FIELD) == Some(&ATTACHED_FLAG)
        })
}

fn test_send_until_delivered(
    fixture: &Fixture,
    network: &str,
    card: &str,
    body: &str,
) -> io::Result<Output> {
    let started = Instant::now();
    loop {
        let delivery = fixture.run_estafette(&["test-send", network, card, body])?;
        if delivery.status.success() {
            return Ok(delivery);
        }
        if started.elapsed() >= TEST_SEND_DELIVERED_WITHIN {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!(
                    "no test send to {card} succeeded within {TEST_SEND_DELIVERED_WITHIN:?}: {}",
                    String::from_utf8_lossy(&delivery.stderr)
                ),
            ));
        }
    }
}

/// Runs `show-peers` until it lists the card attached, failing past `within` with the last listing, whether the bridge still lived and its last standard error lines.
fn wait_until_bridge_attached(
    mut show_peers: impl FnMut() -> io::Result<Output>,
    bridge_exit: impl FnOnce() -> io::Result<Option<ExitStatus>>,
    bridge_stderr: impl FnOnce() -> io::Result<String>,
    card: &str,
    within: Duration,
) -> io::Result<()> {
    let started = Instant::now();
    let mut last_listing = None;
    while started.elapsed() < within {
        let listing = show_peers()?;
        if attached_peer_listed(&listing, card) {
            return Ok(());
        }
        last_listing = Some(listing);
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        attach_failure_text(
            card,
            within,
            last_listing.as_ref(),
            bridge_exit()?,
            &bridge_stderr()?,
        ),
    ))
}

fn attach_failure_text(
    card: &str,
    within: Duration,
    last_listing: Option<&Output>,
    bridge_exit: Option<ExitStatus>,
    bridge_stderr: &str,
) -> String {
    let listing = last_listing.map_or_else(
        || "show-peers did not run".to_owned(),
        |listing| {
            format!(
                "last show-peers: {}, standard output {:?}, standard error {:?}",
                listing.status,
                String::from_utf8_lossy(&listing.stdout),
                String::from_utf8_lossy(&listing.stderr),
            )
        },
    );
    let bridge = bridge_exit.map_or_else(
        || "the bridge still lived".to_owned(),
        |status| format!("the bridge had ended with {status}"),
    );
    let stderr_lines: Vec<&str> = bridge_stderr.lines().collect();
    let stderr_tail = stderr_lines
        .iter()
        .skip(stderr_lines.len().saturating_sub(BRIDGE_STDERR_TAIL_LINES))
        .copied()
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "the bridge did not attach to the inbox socket of {card} within {within:?}; {listing}; {bridge}; last {BRIDGE_STDERR_TAIL_LINES} lines of the bridge's standard error: {stderr_tail:?}"
    )
}

/// Gives the bridge, which serves this test process, a registry entry and the project transcripts of the receiving session.
fn point_bridge_registry_at_session(
    fixture: &mut Fixture,
    session: &ReceivingSession,
) -> Outcome<()> {
    let config_dir = fixture.root.join(CLAUDE_CONFIG_DIRECTORY);
    fs::create_dir_all(config_dir.join(SESSIONS_DIRECTORY))?;
    let session_id = session
        .transcript
        .file_stem()
        .and_then(OsStr::to_str)
        .ok_or("the transcript path has no file name")?;
    let projects_directory = session
        .transcript
        .parent()
        .and_then(Path::parent)
        .ok_or("the transcript path has no project directory")?;
    fs::write(
        config_dir
            .join(SESSIONS_DIRECTORY)
            .join(format!("{}.json", std::process::id())),
        serde_json::json!({ "sessionId": session_id }).to_string(),
    )?;
    std::os::unix::fs::symlink(projects_directory, config_dir.join(PROJECTS_DIRECTORY))?;
    fixture.claude_config_dir = Some(config_dir);
    Ok(())
}

struct Scenario {
    message_id: String,
    bridge_events: Vec<TraceLine>,
    debug_log: String,
    records: Vec<Value>,
    class: PermissionClass,
}

/// Every line of the events files of the bridge runs in the trace directory, a file still being written read up to its last landed line.
fn bridge_events_lines(traces: &Path) -> io::Result<Vec<TraceLine>> {
    let mut lines = Vec::new();
    for entry in fs::read_dir(traces)? {
        let path = entry?.path();
        if is_bridge_events_file(&path) {
            lines.extend(
                parse_trace_lines(&fs::read(&path)?, WritingProcess::MayStillBeWriting)
                    .map_err(|failure| io::Error::other(failure.to_string()))?,
            );
        }
    }
    Ok(lines)
}

/// How many lines of the bridge's events are of the event and name the message.
fn lines_of_event_naming_message(lines: &[TraceLine], event: &str, message_id: &str) -> usize {
    lines
        .iter()
        .filter(|line| {
            line.event == event && line.value(MESSAGE_FIELD) == Some(&Value::from(message_id))
        })
        .count()
}

/// Sends one body from the lab host through the bridge to the running Claude Code session the `ESTAFETTE_ACCEPTANCE_CLAUDE_*` variables name and gathers what that session logged.
fn deliver_through_bridge(body: &str, stored_body: &str) -> Outcome<Scenario> {
    let _turn = BridgeTurn::taken();
    let invitation = required_variable(INVITATION_VARIABLE)?;
    let session = ReceivingSession::from_variables()?;
    let card = format!("acc-{}-{}", std::process::id(), body.len());
    let mut fixture = Fixture::new()?;
    fixture.messaging_socket.clone_from(&session.socket);
    fixture.messaging_token.clone_from(&session.token);
    point_bridge_registry_at_session(&mut fixture, &session)?;
    fixture.run_estafette_successfully(&["network", "join", &invitation])?;
    let network = joined_network_name(&fixture.root)?;
    fixture.run_estafette_successfully(&["create-card", &network, &card, &card])?;
    let member = fixture.spawn_claimed_member(&network, &card)?;
    if member.claimed.pointer("/you/handle") != Some(&Value::from(card.as_str())) {
        return Err(format!("the member did not claim {card}: {}", member.claimed).into());
    }
    let mut bridge = fixture.spawn_bridge()?;
    wait_until_bridge_attached(
        || fixture.run_estafette(&["show-peers", &network]),
        || bridge.0.try_wait(),
        || {
            fs::read(fixture.root.join(BRIDGE_STDERR_FILE))
                .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        },
        &card,
        BRIDGE_ATTACHED_WITHIN,
    )?;

    let debug_log_offset = file_length(&session.debug_log)?;
    let transcript_offset = file_length(&session.transcript)?;
    let delivery = test_send_until_delivered(&fixture, &network, &card, body)?;
    let result_line = String::from_utf8(delivery.stdout)?;
    let result =
        SendResult::parse(&result_line).ok_or("the send result line has no three fields")?;
    if delivery.status.code() != Some(0)
        || result.status != DELIVERED_STATUS
        || result.attached != ATTACHED_FLAG
    {
        return Err(format!("the test send was not delivered: {result_line}").into());
    }

    wait_until(
        EITHER_MARKER_LOGGED,
        DELIVERY_TIMEOUT,
        &session.debug_log,
        |_watch| either_marker_logged(&session.debug_log, debug_log_offset),
    )?;
    let window_ends = SystemTime::now()
        .checked_add(NO_SECOND_DELIVERY_WINDOW)
        .ok_or("the window ends past the wall clock's range")?;
    let traces = fixture.traces_directory()?;
    wait_until(
        NO_SECOND_DELIVERY_WINDOW_ENDED,
        NO_SECOND_DELIVERY_WINDOW_ENDS_WITHIN,
        &traces,
        |watch| {
            watch_each_file_in(&traces, watch)?;
            bridge_alive_line_stamped_from(&traces, window_ends)
        },
    )?;
    let transcript = text_appended_since(&session.transcript, transcript_offset)?;
    Ok(Scenario {
        message_id: result.id.to_owned(),
        bridge_events: bridge_events_lines(&traces)?,
        debug_log: text_appended_since(&session.debug_log, debug_log_offset)?,
        records: peer_records_with_body(&transcript, stored_body),
        class: session.class(),
    })
}

fn assert_one_peer_message_arrived_without_a_hold(scenario: &Scenario) {
    let debug_log = &scenario.debug_log;
    assert_eq!(
        lines_with_marker(debug_log, HELD_LINE_MARKER),
        0,
        "{debug_log}"
    );
    assert_eq!(
        lines_with_marker(debug_log, DELIVERED_LINE_MARKER),
        1,
        "the receiving session logged other than one delivery by the end of at least the {NO_SECOND_DELIVERY_WINDOW:?} after the first: {debug_log}"
    );
    for event in [FRAME_RECEIVED_EVENT, NOTICE_WRITTEN_EVENT] {
        assert_eq!(
            lines_of_event_naming_message(&scenario.bridge_events, event, &scenario.message_id),
            1,
            "the bridge's events file holds other than one {event} line naming message {}",
            scenario.message_id
        );
    }
    let records = &scenario.records;
    assert_eq!(
        records.len(),
        1,
        "the transcript holds other than one peer message by the end of at least the {NO_SECOND_DELIVERY_WINDOW:?} after the first delivery: {records:?}"
    );
    for record in records {
        assert_eq!(
            record.pointer("/origin/name"),
            Some(&Value::from(SENDER_HANDLE)),
            "{record}"
        );
        assert_eq!(
            record.pointer("/origin/fromMode"),
            Some(&Value::from(scenario.class.to_string())),
            "{record}"
        );
    }
}

#[test]
fn harness_2_1_319_the_bridge_delivers_one_peer_message_per_inbox_frame_without_a_hold() {
    assert_one_peer_message_arrived_without_a_hold(&deliver_through_bridge(BODY, BODY).unwrap());
}

#[test]
fn harness_2_1_319_a_body_holding_the_closing_tag_is_delivered_with_the_tag_rewritten_as_a_native_send_is()
 {
    assert_one_peer_message_arrived_without_a_hold(
        &deliver_through_bridge(
            BODY_HOLDING_THE_CLOSING_TAG,
            BODY_HOLDING_THE_CLOSING_TAG_AS_STORED,
        )
        .unwrap(),
    );
}

#[cfg(test)]
mod lab_support {
    use super::*;

    #[test]
    fn lab_support_a_bridge_turn_keeps_every_other_test_from_serving_a_bridge_while_it_is_held() {
        let _turn = BridgeTurn::taken();
        assert!(
            matches!(BRIDGE_TURN.try_lock(), Err(TryLockError::WouldBlock)),
            "a second bridge could start while a bridge's turn was held"
        );
    }

    #[test]
    fn lab_support_a_bridge_turn_is_taken_after_a_test_failed_while_holding_it() {
        let failed_holder = std::thread::spawn(|| {
            let _turn = BridgeTurn::taken();
            panic!("a live test failed while its bridge served");
        });
        assert!(failed_holder.join().is_err());
        drop(BridgeTurn::taken());
    }

    const MISS_WITHIN: Duration = Duration::from_millis(20);
    const MISS_CARD: &str = "acc-731-4";

    fn exited_with(code: u8) -> ExitStatus {
        Command::new("sh")
            .arg("-c")
            .arg(format!("exit {code}"))
            .status()
            .unwrap()
    }

    fn show_peers_output(code: u8, stdout: &str, stderr: &str) -> Output {
        Output {
            status: exited_with(code),
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
        }
    }

    fn attach_wait_failure(
        listing: &Output,
        bridge_exit: Option<ExitStatus>,
        bridge_stderr: &str,
    ) -> String {
        wait_until_bridge_attached(
            || Ok(listing.clone()),
            || Ok(bridge_exit),
            || Ok(bridge_stderr.to_owned()),
            MISS_CARD,
            MISS_WITHIN,
        )
        .unwrap_err()
        .to_string()
    }

    #[test]
    fn lab_support_an_attach_wait_that_ran_out_names_what_show_peers_printed_and_how_the_ended_bridge_ended()
     {
        let bridge_stderr = (1..=12)
            .map(|number| format!("line {number}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(
            attach_wait_failure(
                &show_peers_output(1, "no network\n", "observer failed\n"),
                Some(exited_with(3)),
                &bridge_stderr,
            ),
            "the bridge did not attach to the inbox socket of acc-731-4 within 20ms; last show-peers: exit status: 1, standard output \"no network\\n\", standard error \"observer failed\\n\"; the bridge had ended with exit status: 3; last 10 lines of the bridge's standard error: \"line 3\\nline 4\\nline 5\\nline 6\\nline 7\\nline 8\\nline 9\\nline 10\\nline 11\\nline 12\""
        );
    }

    #[test]
    fn lab_support_an_attach_wait_that_ran_out_names_a_bridge_that_still_lived_and_a_member_not_attached()
     {
        assert_eq!(
            attach_wait_failure(
                &show_peers_output(0, "acc-731-4\tpeer\tfalse\n", ""),
                None,
                "",
            ),
            "the bridge did not attach to the inbox socket of acc-731-4 within 20ms; last show-peers: exit status: 0, standard output \"acc-731-4\\tpeer\\tfalse\\n\", standard error \"\"; the bridge still lived; last 10 lines of the bridge's standard error: \"\""
        );
    }

    #[test]
    fn lab_support_an_attach_wait_ends_when_show_peers_lists_the_card_attached() {
        wait_until_bridge_attached(
            || {
                Ok(show_peers_output(
                    0,
                    "other\tpeer\ttrue\nacc-731-4\tpeer\ttrue\n",
                    "",
                ))
            },
            || Ok(None),
            || Ok(String::new()),
            MISS_CARD,
            MISS_WITHIN,
        )
        .unwrap();
    }
}
