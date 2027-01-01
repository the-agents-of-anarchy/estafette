use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs::{self, FileTimes};
use std::io::{self, BufRead, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Output, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

use bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound};
use called_programs::programs_called_by;
use close_standard_input::close_standard_input;
use common::{
    BRIDGE, BRIDGE_ALIVE_EVENT, Fixture, KEEPER_PROGRAM, Member, SYSTEM_PROGRAMS_PATH,
    bridge_alive_line_stamped_from, bridge_events_lines, events_lines_of, watch_each_file_in,
};
use estafette_bridge_claude::discover::{
    Pid, ProcessEntry, ProcessTable, ProcessTableError, SystemProcessTable, socket_files_in,
};
use estafette_bridge_claude::doctor::{dropped_frames_path, other_bridges_of};
use estafette_private_entry::{OWNER_ONLY_FILE_MODE, create_unique_temporary_file};
use estafette_trace::{
    MEMBER_KEY_PREFIX, Program, TraceDirectory, VARIABLES, Variable, events_trace_file_name,
};
use estafette_trace_reader::{WritingProcess, parse_trace_lines};
use file_growth::{GrowthWatch, WaitEnded, first_found_as_files_grow};
use name_in_use::NAME_IN_USE;
use output_of_a_started_program::output_of_a_started_program;
use over_after_what_it_started::{RUNS_UNTIL_KILLED, assert_over_after_what_it_started};
use process_limits::{
    CORE_LIMIT_WITHOUT_A_DUMP, RAISED_CORE_LIMIT, UNRAISABLE_CORE_LIMIT, under_core_limit,
};
use rust_sources::rust_sources_beneath;
use serde_json::{Value, json};
use started_program::{StartedProgram, fail_unless_already_failing};
#[cfg(target_os = "macos")]
use telling_ps::{CORE_LIMIT_TOLD_FILE, search_path_to_a_telling_ps};
use variables_with_another_rule::VARIABLES_WITH_ANOTHER_RULE;

#[cfg(test)]
#[path = "common/a_new_line_to_the_same_network.rs"]
mod a_new_line_to_the_same_network;
#[cfg(test)]
#[path = "common/as_whom_at_each_moment.rs"]
mod as_whom_at_each_moment;
#[path = "../../../core/tests/common/bounded_command.rs"]
mod bounded_command;
#[cfg(test)]
#[path = "common/called_programs.rs"]
mod called_programs;
#[cfg(test)]
#[path = "../../../core/tests/common/close_standard_input.rs"]
mod close_standard_input;
mod common;
#[cfg(test)]
#[path = "../../../core/tests/support/file_growth.rs"]
mod file_growth;
#[path = "../../../core/tests/common/name_in_use.rs"]
mod name_in_use;
#[cfg(test)]
#[path = "../../../core/tests/common/output_of_a_started_program.rs"]
mod output_of_a_started_program;
#[cfg(test)]
#[path = "../../../core/tests/common/over_after_what_it_started.rs"]
mod over_after_what_it_started;
#[path = "../../../core/tests/common/process_limits.rs"]
mod process_limits;
#[cfg(test)]
#[path = "../../../core/tests/common/rust_sources.rs"]
mod rust_sources;
#[path = "../src/seeded.rs"]
mod seeded;
#[cfg(test)]
#[path = "../../../core/tests/common/started_program.rs"]
mod started_program;
#[cfg(target_os = "macos")]
#[path = "../../../core/tests/common/telling_ps.rs"]
mod telling_ps;
#[path = "../../../core/tests/common/variables_with_another_rule.rs"]
mod variables_with_another_rule;

const NETWORK: &str = "lab";
const CARD: &str = "ana";
const DOCTOR_CHECK_COUNT: usize = 7;
/// Lines that the doctor of the keeper prints, its own first and then the program's.
const LINES_OF_THE_KEEPERS_DOCTOR: [&str; 3] = ["met-members\tpass", "relays\tpass", "peers\tpass"];
/// The event a later bridge of a session records as it leaves the session to the one that serves it.
const ALREADY_SERVED_EVENT: &str = "process.already_served";
/// The event the bridge records when it connects to a member's inbox.
const INBOX_CONNECTED_EVENT: &str = "inbox.connected";
/// Taken by each test that serves this test process's pid, since of two bridges for one harness one ends.
static BRIDGE_TURN: Mutex<()> = Mutex::new(());
#[cfg(target_os = "macos")]
const NO_SUCH_FILE_ERROR_NUMBER: i32 = 2;
const BRIDGE_START_DEADLINE: Duration = Duration::from_secs(30);

fn wait_until_the_bridge_has_started(fixture: &Fixture) -> Result<(), String> {
    wait_until_the_bridge_serves(fixture, Pid(std::process::id()))
}

/// Waits until the bridge of the harness process has decided to stay and serves it.
fn wait_until_the_bridge_serves(fixture: &Fixture, harness_pid: Pid) -> Result<(), String> {
    let temporary_directory = fixture.temporary_directory();
    let dropped_frames_file = dropped_frames_path(&temporary_directory, harness_pid);
    let mut watch = GrowthWatch::of_path(&temporary_directory)?;
    let started = first_found_as_files_grow(
        &mut watch,
        BRIDGE_START_DEADLINE,
        Instant::now,
        || {},
        |_watch| dropped_frames_file.exists().then_some(()),
    );
    match started {
        Ok(()) => Ok(()),
        Err(WaitEnded::RanOut) => Err(format!(
            "the bridge wrote no dropped-frames file {} within {BRIDGE_START_DEADLINE:?}",
            dropped_frames_file.display()
        )),
        Err(WaitEnded::Watcher(ending)) => Err(ending.to_string()),
    }
}

/// Whether the member's answer is none of a failure, which alone holds a code.
fn call_succeeded(answer: &Value) -> bool {
    answer.get("code").is_none()
}

#[test]
fn spec_3_12_doctor_passes_every_check_for_a_bridge_beside_a_real_binary_serving_mcp() {
    let fixture = Fixture::new().unwrap();
    fixture
        .type_to_the_keeper(&["network", "create", NETWORK])
        .unwrap();
    fixture.type_to_the_keeper(&["create", CARD]).unwrap();
    install_built_programs_of_a_server(&fixture).unwrap();
    let _messaging_socket = UnixListener::bind(&fixture.messaging_socket).unwrap();
    let member = fixture.spawn_claimed_member(CARD).unwrap();
    assert!(call_succeeded(&member.claimed), "{}", member.claimed);
    assert_eq!(member.claimed["joined"], CARD, "{}", member.claimed);
    let _turn = BRIDGE_TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let _bridge = fixture.spawn_bridge().unwrap();

    wait_until_the_bridge_has_started(&fixture).unwrap();
    assert!(an_inbox_client_connected_by(
        &fixture.traces_directory().unwrap()
    ));
    let run_the_doctor = || {
        fixture
            .bridge()
            .arg("doctor")
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap()
    };
    let doctor = run_the_doctor();
    let report = String::from_utf8(doctor.stdout).unwrap();
    assert_eq!(doctor.status.code(), Some(0), "{report}");
    assert_eq!(
        report.lines().filter(|line| line.starts_with("ok")).count(),
        DOCTOR_CHECK_COUNT,
        "{report}"
    );
    for line in LINES_OF_THE_KEEPERS_DOCTOR {
        assert!(report.contains(line), "{report}");
    }

    let keeper_whose_doctor_fails = keeper_of(env!("CARGO_PKG_VERSION"), 1);
    fs::remove_file(
        installed_programs_of(&fixture)
            .unwrap()
            .join(KEEPER_PROGRAM),
    )
    .unwrap();
    install_program(&fixture, KEEPER_PROGRAM, &keeper_whose_doctor_fails).unwrap();
    assert_eq!(
        run_the_doctor().status.code(),
        Some(EXIT_CHECK_FAILED_CODE),
        "a failed doctor of the keeper fails this one"
    );
}

/// The line of the bridge's doctor on a server that has joined as `CARD` in `team`.
const JOINED_IN_TEAM: &str = "ok    binary process found: joined as ana in the network team";

/// A server that has joined in `team` as `CARD`, by that network's name in its own variables alone, its programs installed.
fn member_of_team(fixture: &mut Fixture) -> Result<Member, Box<dyn std::error::Error>> {
    install_built_programs_of_a_server(fixture)?;
    fixture.variables = vec![(Variable::Network.name(), TEAM_NETWORK.into())];
    fixture.type_to_the_keeper(&["create", CARD])?;
    let member = fixture.spawn_claimed_member(CARD)?;
    fixture.variables.clear();
    if member.claimed.get("joined") == Some(&json!(CARD)) {
        Ok(member)
    } else {
        Err(member.claimed.to_string().into())
    }
}

/// What the doctor of the bridge ends with and prints beside a bridge that takes up the messages of the fixture's server.
fn told_by_the_doctor_beside_a_bridge(
    fixture: &Fixture,
) -> Result<(Option<i32>, String), Box<dyn std::error::Error>> {
    let _messaging_socket = UnixListener::bind(&fixture.messaging_socket)?;
    let _turn = BRIDGE_TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let _bridge = fixture.spawn_bridge()?;
    if !an_inbox_client_connected_by(&fixture.traces_directory()?) {
        return Err(told_by_the_bridge(fixture)?.into());
    }
    let told = fixture
        .bridge()
        .arg("doctor")
        .output_within(COMMAND_ENDS_WITHIN)?;
    Ok((told.status.code(), String::from_utf8(told.stdout)?))
}

/// Point 4b, the first row of the reader's table: the keeper would take `local`, where all is well, and the session is in `team`, whose host is dead.
#[test]
fn the_server_says_as_whom_4b_the_doctors_tell_the_dead_host_of_the_sessions_network_beside_another()
 {
    let mut fixture = Fixture::new().unwrap();
    for typed in [
        &["network", "create", LOCAL_NETWORK][..],
        &["network", "create", TEAM_NETWORK],
        &[
            "network",
            "prepare-host",
            TEAM_NETWORK,
            DOMAIN_LEADING_NOWHERE,
        ],
    ] {
        fixture.type_to_the_keeper(typed).unwrap();
    }
    let member = member_of_team(&mut fixture).unwrap();

    let (status, report) = told_by_the_doctor_beside_a_bridge(&fixture).unwrap();
    let note = member.claimed["note"].as_str().unwrap();
    let named_by_the_note = note
        .split('`')
        .find(|words| words.contains("estafette doctor"))
        .unwrap();
    let typed_in_a_shell = fixture
        .program(SHELL.into())
        .args(["-c", named_by_the_note])
        .env(
            "PATH",
            format!(
                "{}:{SYSTEM_PROGRAMS_PATH}",
                installed_programs_of(&fixture).unwrap().display()
            ),
        )
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();

    assert_eq!(status, Some(EXIT_CHECK_FAILED_CODE), "{report}");
    let told_in_a_shell = String::from_utf8(typed_in_a_shell.stdout).unwrap();
    for told in [&report, &told_in_a_shell] {
        assert!(
            told.lines().any(|line| line.starts_with("relays\tfail\t")),
            "{told}"
        );
    }
    assert!(
        report.lines().any(|line| line == JOINED_IN_TEAM),
        "{report}"
    );
}

/// Point 4b, the second row of the reader's table: the keeper takes none of two networks unasked, and the session is in one of them, where all is well.
#[test]
fn the_server_says_as_whom_4b_the_doctors_pass_a_session_of_one_of_two_networks_without_local() {
    let mut fixture = Fixture::new().unwrap();
    for network in [TEAM_NETWORK, "work"] {
        fixture
            .type_to_the_keeper(&["network", "create", network])
            .unwrap();
    }
    let _member = member_of_team(&mut fixture).unwrap();

    let (status, report) = told_by_the_doctor_beside_a_bridge(&fixture).unwrap();

    assert_eq!(status, Some(0), "{report}");
    assert!(
        report.lines().any(|line| line == JOINED_IN_TEAM),
        "{report}"
    );
}

/// What the doctor of a keeper tells of a network with a living and a dead host.
const RELAYS_BESIDE_A_DEAD_HOST: &str =
    "relays\tpass\trelays answering: 1 of 2; https://gone.example/ does not answer within 5s";

#[test]
fn a_host_is_given_up_decision_1_the_doctor_passes_where_the_keepers_passes_beside_a_dead_host_and_names_that_host()
 {
    let mut fixture = Fixture::new().unwrap();
    fixture
        .type_to_the_keeper(&["network", "create", TEAM_NETWORK])
        .unwrap();
    let _member = member_of_team(&mut fixture).unwrap();
    fs::remove_file(
        installed_programs_of(&fixture)
            .unwrap()
            .join(KEEPER_PROGRAM),
    )
    .unwrap();
    let keeper = keeper_whose_doctor(
        env!("CARGO_PKG_VERSION"),
        &format!("echo '{RELAYS_BESIDE_A_DEAD_HOST}'"),
    );
    install_program(&fixture, KEEPER_PROGRAM, &keeper).unwrap();

    let (status, report) = told_by_the_doctor_beside_a_bridge(&fixture).unwrap();

    assert_eq!(status, Some(0), "{report}");
    assert!(
        report.lines().any(|line| line == RELAYS_BESIDE_A_DEAD_HOST),
        "{report}"
    );
}

/// Point 4b: the network that the server was started with is gone, and the keeper's doctor says so in place of passing the one that is here.
#[test]
fn the_server_says_as_whom_4b_the_doctors_tell_that_the_network_of_the_servers_start_is_gone() {
    let mut fixture = Fixture::new().unwrap();
    fixture
        .type_to_the_keeper(&["network", "create", LOCAL_NETWORK])
        .unwrap();
    install_built_programs_of_a_server(&fixture).unwrap();
    fixture.variables = vec![(Variable::Network.name(), TEAM_NETWORK.into())];
    let mut member = Member::over(
        fixture
            .command_beside_the_keeper("mcp")
            .args(["--name", CARD]),
        &fixture.root.programs,
    )
    .unwrap();
    fixture.variables.clear();
    let answer = member.call("peers", &json!({})).unwrap();
    assert_eq!(answer["code"], "not_joined", "{answer}");

    let (status, report) = told_by_the_doctor_beside_a_bridge(&fixture).unwrap();

    assert_eq!(status, Some(EXIT_CHECK_FAILED_CODE), "{report}");
    assert!(
        report
            .lines()
            .any(|line| line.starts_with("config\tfail\tthere is no network team here: ")),
        "{report}"
    );
}

/// Point 4b: a server that knows no name of its network, which no keeper here has, leads the keeper's doctor nowhere.
#[test]
fn the_server_says_as_whom_4b_the_doctor_names_no_network_where_the_server_knows_none() {
    let mut fixture = Fixture::new().unwrap();
    let invitation = invitation_with_a_card_in(&fixture.root.join("cards")).unwrap();
    install_program(&fixture, ESTAFETTE_PROGRAM, "#!/bin/sh\n").unwrap();
    let keeper = keeper_of(env!("CARGO_PKG_VERSION"), 0);
    install_program(&fixture, KEEPER_PROGRAM, &keeper).unwrap();
    fixture.variables = vec![(INVITATION_VARIABLE, invitation.into())];
    let mut member = member_handed_its_network_alone(&fixture).unwrap();
    let answer = member.call("join", &json!({"name": CARD})).unwrap();
    assert_eq!(answer["joined"], CARD, "{answer}");

    let (_, report) = told_by_the_doctor_beside_a_bridge(&fixture).unwrap();

    assert!(
        report
            .lines()
            .any(|line| line == "ok    binary process found: joined as ana"),
        "{report}"
    );
    assert!(report.ends_with(WHAT_THE_KEEPERS_DOCTOR_PRINTS), "{report}");
}

#[test]
fn spec_3_12_the_bridge_connects_to_the_inbox_of_a_member_its_session_started() {
    let fixture = Fixture::new().unwrap();
    fixture
        .type_to_the_keeper(&["network", "create", NETWORK])
        .unwrap();
    fixture.type_to_the_keeper(&["create", CARD]).unwrap();
    let _messaging_socket = UnixListener::bind(&fixture.messaging_socket).unwrap();
    let member = fixture.spawn_claimed_member(CARD).unwrap();
    assert!(call_succeeded(&member.claimed), "{}", member.claimed);
    let _turn = BRIDGE_TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let _bridge = fixture.spawn_bridge().unwrap();

    let traces = fixture.traces_directory().unwrap();
    let mut watch = GrowthWatch::of_path(&traces).unwrap();
    let connected = first_found_as_files_grow(
        &mut watch,
        BRIDGE_START_DEADLINE,
        Instant::now,
        || {},
        |watch| {
            watch_each_file_in(&traces, watch).unwrap();
            bridge_events_lines(&traces)
                .unwrap()
                .iter()
                .any(|line| line.event == INBOX_CONNECTED_EVENT)
                .then_some(())
        },
    );

    assert!(
        connected.is_ok(),
        "the bridge connected to no inbox within {BRIDGE_START_DEADLINE:?}"
    );
}

/// What the shell makes the words a program was run with, in one line.
#[cfg(target_os = "macos")]
const WORDS_OF_THE_RUN: &str = "$*";
/// The process every other one descends from, which no session started.
#[cfg(target_os = "macos")]
const FIRST_PROCESS: u32 = 1;
/// An id of a process in a container that shares the directory, larger than any of this system, which `ps` refuses with a word.
const PROCESS_OF_A_CONTAINER: u32 = 4_194_304;
/// A session of the shell that starts the program it is given as a server beside the keeper it is given.
#[cfg(target_os = "macos")]
const STARTS_A_SERVER_AND_WAITS_FOR_IT: &str = "\"$0\" mcp --keeper \"$1\"; exit";
/// How many looks at single processes must have begun before the last finished one is judged.
#[cfg(target_os = "macos")]
const LOOKS_WATCHED: usize = 3;

/// The process that a run of `ps` asked for alone, or none where it asked for every one.
#[cfg(target_os = "macos")]
fn process_asked_for_alone(words: &str) -> Option<u32> {
    words
        .split_whitespace()
        .skip_while(|word| *word != "-p")
        .nth(1)?
        .parse()
        .ok()
}

#[cfg(target_os = "macos")]
#[test]
fn a_look_asks_the_system_for_the_session_and_its_own_server_alone_beside_strangers_and_the_dead() {
    let fixture = Fixture::new().unwrap();
    let (stand_ins, note) = ps_that_notes(&fixture, WORDS_OF_THE_RUN).unwrap();
    fixture
        .type_to_the_keeper(&["network", "create", NETWORK])
        .unwrap();
    let _messaging_socket = UnixListener::bind(&fixture.messaging_socket).unwrap();
    let _session = common::Member::over(
        Command::new(SHELL)
            .env_clear()
            .envs(fixture.own_directories())
            .args(["-c", STARTS_A_SERVER_AND_WAITS_FOR_IT])
            .arg(Fixture::binary_path())
            .arg(Fixture::keeper_path()),
        &fixture.root.programs,
    )
    .unwrap();
    let runtime = runtime_directory_of(&fixture).unwrap();
    let [server] = socket_files_in(&runtime).unwrap()[..] else {
        panic!("the session's server alone has a socket by now");
    };
    let session = SystemProcessTable
        .list()
        .unwrap()
        .into_iter()
        .find(|entry| entry.pid == server.pid)
        .unwrap()
        .parent_pid
        .0;
    let ended: u32 = exited_harness_pid().unwrap().parse().unwrap();
    let strangers = [FIRST_PROCESS, std::os::unix::process::parent_id()];
    let listener_named_for = |pid| UnixListener::bind(runtime.join(format!("{pid}.sock"))).unwrap();
    let _listening = strangers.map(listener_named_for);
    drop([ended, PROCESS_OF_A_CONTAINER].map(listener_named_for));
    let mut watch = GrowthWatch::of_path(&note).unwrap();
    let _bridge = fixture
        .started_bridge(
            fixture
                .bridge()
                .env("PATH", &stand_ins)
                .args(["run", &session.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        )
        .unwrap();

    let asked_by_now = || -> Vec<Option<u32>> {
        let runs = fs::read_to_string(&note).unwrap();
        runs.lines().map(process_asked_for_alone).collect()
    };
    let looks_begun =
        |asked: &[Option<u32>]| asked.iter().filter(|pid| **pid == Some(session)).count();
    let asked = first_found_as_files_grow(
        &mut watch,
        BRIDGE_START_DEADLINE,
        Instant::now,
        || {},
        |_watch| Some(asked_by_now()).filter(|asked| looks_begun(asked) >= LOOKS_WATCHED),
    )
    .unwrap_or_else(|_ended| {
        panic!(
            "ps was not asked for the session alone {LOOKS_WATCHED} times within {BRIDGE_START_DEADLINE:?}, but for {:?}",
            asked_by_now()
        )
    });

    let last_finished_look = asked.rsplit(|pid| *pid == Some(session)).nth(1);
    assert_eq!(
        last_finished_look,
        Some(&[Some(server.pid.0); 2][..]),
        "once for its command line and once for its executable: {asked:?}"
    );
    for pid in strangers.into_iter().chain([ended, PROCESS_OF_A_CONTAINER]) {
        assert!(
            !asked.contains(&Some(pid)),
            "process {pid} was asked for after the first look: {asked:?}"
        );
    }
}

/// A directory with nothing in it, standing for a `PATH` on which no program can be found.
fn directory_without_programs(fixture: &Fixture) -> io::Result<PathBuf> {
    let directory = fixture.root.join("no-programs");
    fs::create_dir(&directory)?;
    Ok(directory)
}

#[cfg(target_os = "linux")]
#[test]
fn spec_3_12_doctor_passes_every_check_on_linux_where_no_program_can_be_found() {
    let fixture = Fixture::new().unwrap();
    let no_programs = directory_without_programs(&fixture).unwrap();
    fixture
        .type_to_the_keeper(&["network", "create", NETWORK])
        .unwrap();
    fixture.type_to_the_keeper(&["create", CARD]).unwrap();
    install_built_programs_of_a_server(&fixture).unwrap();
    let _messaging_socket = UnixListener::bind(&fixture.messaging_socket).unwrap();
    let member = fixture.spawn_claimed_member(CARD).unwrap();
    assert!(call_succeeded(&member.claimed), "{}", member.claimed);
    let bridge_errors = fixture.root.join(common::BRIDGE_STDERR_FILE);
    let _turn = BRIDGE_TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let _bridge = fixture
        .started_bridge(
            fixture
                .bridge()
                .env("PATH", &no_programs)
                .args(["run", &std::process::id().to_string()])
                .stdout(Stdio::null())
                .stderr(fs::File::create(&bridge_errors).unwrap()),
        )
        .unwrap();

    wait_until_the_bridge_has_started(&fixture).unwrap_or_else(|failure| {
        panic!(
            "{failure}; the bridge said: {}",
            fs::read_to_string(&bridge_errors).unwrap()
        )
    });
    assert!(an_inbox_client_connected_by(
        &fixture.traces_directory().unwrap()
    ));
    let doctor = fixture
        .bridge()
        .env("PATH", &no_programs)
        .arg("doctor")
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();

    let report = String::from_utf8(doctor.stdout).unwrap();
    let errors = String::from_utf8_lossy(&doctor.stderr);
    assert_eq!(doctor.status.code(), Some(0), "{report}{errors}");
    assert_eq!(
        report.lines().filter(|line| line.starts_with("ok")).count(),
        DOCTOR_CHECK_COUNT,
        "{report}"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn spec_3_12_the_doctor_fails_the_checks_of_the_process_table_with_the_cause_where_ps_cannot_be_found()
 {
    let fixture = Fixture::new().unwrap();
    let no_programs = directory_without_programs(&fixture).unwrap();

    let doctor = fixture
        .bridge()
        .env("PATH", &no_programs)
        .arg("doctor")
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();

    let report = String::from_utf8(doctor.stdout).unwrap();
    let errors = String::from_utf8_lossy(&doctor.stderr);
    assert_eq!(
        doctor.status.code(),
        Some(EXIT_CHECK_FAILED_CODE),
        "{report}{errors}"
    );
    for check in [
        "bridge process runs for this session",
        "bridge is a child of Claude Code",
        "binary process found",
    ] {
        let line = format!(
            "FAIL  {check}: cannot run ps: {}",
            std::io::Error::from_raw_os_error(NO_SUCH_FILE_ERROR_NUMBER)
        );
        assert!(report.lines().any(|reported| reported == line), "{report}");
    }
}

/// The soft and the hard core limit a doctor of the bridge runs under, told by the `ps` it asks.
#[cfg(target_os = "macos")]
fn core_limit_of_a_started_bridge(fixture: &Fixture) -> io::Result<String> {
    let mut doctor = fixture.bridge();
    doctor
        .env("PATH", search_path_to_a_telling_ps(&fixture.root)?)
        .arg("doctor");
    under_core_limit(RAISED_CORE_LIMIT, &doctor).output_within(COMMAND_ENDS_WITHIN)?;
    fs::read_to_string(fixture.root.join(CORE_LIMIT_TOLD_FILE))
        .map(|told| told.trim_end().to_owned())
}

/// How the row of a process's core limits begins among its limits in `/proc`.
#[cfg(target_os = "linux")]
const PROC_CORE_LIMIT_ROW: &str = "Max core file size";
/// The limits a row of `/proc` holds before their unit: the soft one and the hard one.
#[cfg(target_os = "linux")]
const SOFT_AND_HARD_LIMITS: usize = 2;

/// The soft and the hard core limit a serving bridge runs under, as `/proc` tells them.
#[cfg(target_os = "linux")]
fn core_limit_of_a_started_bridge(fixture: &Fixture) -> io::Result<String> {
    let _turn = BRIDGE_TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let mut run = fixture.bridge();
    run.args(["run", &std::process::id().to_string()]);
    let bridge =
        fixture.started_bridge(under_core_limit(RAISED_CORE_LIMIT, &run).stdout(Stdio::null()))?;
    wait_until_the_bridge_has_started(fixture).map_err(io::Error::other)?;
    let limits = fs::read_to_string(format!("/proc/{}/limits", bridge.id()))?;
    let core_line = limits
        .lines()
        .find_map(|line| line.strip_prefix(PROC_CORE_LIMIT_ROW))
        .ok_or_else(|| io::Error::other(format!("no core limit among {limits}")))?;
    Ok(core_line
        .split_whitespace()
        .take(SOFT_AND_HARD_LIMITS)
        .collect::<Vec<_>>()
        .join(" "))
}

#[test]
fn a_crash_of_the_bridge_writes_none_of_its_memory_whatever_core_limit_it_was_started_with() {
    let fixture = Fixture::new().unwrap();

    let core_limit = core_limit_of_a_started_bridge(&fixture).unwrap();

    assert_eq!(core_limit, CORE_LIMIT_WITHOUT_A_DUMP);
}

#[test]
fn a_core_limit_the_bridge_may_not_raise_ends_no_command_and_adds_no_line() {
    let mut version = Command::new(BRIDGE);
    version.env_clear().arg("--version");

    let told = under_core_limit(UNRAISABLE_CORE_LIMIT, &version)
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();

    assert_eq!(told.status.code(), Some(0), "{told:?}");
    assert_eq!(
        String::from_utf8_lossy(&told.stdout),
        format!("estafette-bridge-claude {}\n", env!("CARGO_PKG_VERSION"))
    );
    assert_eq!(String::from_utf8_lossy(&told.stderr), "");
}

const PRIVATE_DIRECTORY_MODE: u32 = 0o700;
const PRIVATE_FILE_MODE: u32 = 0o600;
const PERMISSION_BITS: u32 = 0o777;
const SPEC_RUN_HEX_CHARS: usize = 16;
const USAGE_EXIT_CODE: i32 = 2;

/// The pid of a process that has already exited, so a bridge started for it serves nothing and ends.
fn exited_harness_pid() -> io::Result<String> {
    let told = Command::new(SHELL)
        .args(["-c", "echo $$"])
        .output_within(COMMAND_ENDS_WITHIN)?;
    let process_id = String::from_utf8(told.stdout).map_err(io::Error::other)?;
    Ok(process_id.trim_end().to_owned())
}

fn run_bridge(fixture: &Fixture, words: &[&str]) -> io::Result<Output> {
    fixture
        .bridge()
        .args(words)
        .output_within(COMMAND_ENDS_WITHIN)
}

fn mode_of(path: &Path) -> io::Result<u32> {
    Ok(fs::metadata(path)?.permissions().mode() & PERMISSION_BITS)
}

#[test]
fn observability_decision_3_the_binary_names_its_events_file_first_on_standard_error_and_writes_it_under_the_data_directory()
 {
    let fixture = Fixture::new().unwrap();

    let output = run_bridge(&fixture, &["run", &exited_harness_pid().unwrap()]).unwrap();

    let errors = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(0), "{errors}");
    let traces = fixture.traces_directory().unwrap();
    let first_line = errors.lines().next().unwrap();
    let events_file = PathBuf::from(
        first_line
            .strip_prefix("writing the debug trace: ")
            .and_then(|rest| rest.strip_suffix(" (safe to post)"))
            .unwrap_or_else(|| panic!("first line names no events file: {first_line}")),
    );
    assert_eq!(events_file.parent(), Some(traces.as_path()));
    let file_name = events_file.file_name().unwrap().to_str().unwrap();
    let run_hex = file_name
        .strip_suffix("-bridge.events.jsonl")
        .and_then(|run_name| run_name.split('-').nth(1))
        .unwrap_or_else(|| panic!("not a bridge events file: {file_name}"));
    assert_eq!(run_hex.len(), SPEC_RUN_HEX_CHARS, "{file_name}");
    assert_eq!(mode_of(&traces).unwrap(), PRIVATE_DIRECTORY_MODE);
    assert_eq!(mode_of(&events_file).unwrap(), PRIVATE_FILE_MODE);
    let events = fs::read(&events_file).unwrap();
    let lines = parse_trace_lines(&events, WritingProcess::Ended).unwrap();
    let first_event = lines.first().unwrap();
    assert_eq!(first_event.event, "process.started", "{lines:?}");
    assert_eq!(first_event.run, run_hex, "{lines:?}");
    assert_eq!(first_event.n, 0, "{lines:?}");
    assert!(first_event.node.is_none(), "{lines:?}");
}

#[test]
fn observability_decision_3_the_binary_run_with_no_debug_names_no_trace_and_creates_no_trace_directory()
 {
    let fixture = Fixture::new().unwrap();

    let output = run_bridge(
        &fixture,
        &["run", &exited_harness_pid().unwrap(), "--no-debug"],
    )
    .unwrap();

    let errors = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(0), "{errors}");
    assert!(!errors.contains("debug trace"), "{errors}");
    assert!(!fixture.data_home().exists());
}

#[test]
fn observability_decision_3_the_binary_prints_the_help_of_run_with_the_trace_it_writes() {
    let fixture = Fixture::new().unwrap();

    let output = run_bridge(&fixture, &["run", "--help"]).unwrap();

    let help = String::from_utf8(output.stdout).unwrap();
    assert_eq!(output.status.code(), Some(0), "{help}");
    assert!(help.contains(&TraceDirectory::described()), "{help}");
    assert!(help.contains("safe to post"), "{help}");
    assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
}

#[test]
fn spec_3_12_the_binary_refuses_a_malformed_command_line_with_the_usage_naming_every_form() {
    let fixture = Fixture::new().unwrap();

    for refused in [&["run", "--no-debug", "4242"][..], &["--version", "extra"]] {
        let output = run_bridge(&fixture, refused).unwrap();

        assert_eq!(output.status.code(), Some(USAGE_EXIT_CODE), "{refused:?}");
        assert_eq!(
            String::from_utf8(output.stderr).unwrap(),
            "usage: estafette-bridge-claude run <session-pid> [--debug | --no-debug] | run --help | doctor | whose <server-pid> | --version\n",
            "{refused:?}"
        );
    }
    assert!(!fixture.data_home().exists());
}

const EMPTY_WORKING_DIRECTORY: &str = "empty-working-directory";

#[test]
fn release_decision_3_the_binary_tells_its_version_with_no_environment_and_writes_nothing() {
    let fixture = Fixture::new().unwrap();
    let empty = fixture.root.join(EMPTY_WORKING_DIRECTORY);
    fs::create_dir(&empty).unwrap();

    let told = Command::new(BRIDGE)
        .arg("--version")
        .env_clear()
        .current_dir(&empty)
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();

    assert_eq!(String::from_utf8(told.stderr).unwrap(), "");
    assert_eq!(
        String::from_utf8(told.stdout).unwrap(),
        format!("estafette-bridge-claude {}\n", env!("CARGO_PKG_VERSION"))
    );
    assert_eq!(told.status.code(), Some(0));
    assert_eq!(fs::read_dir(&empty).unwrap().count(), 0);
}

const SHELL: &str = "sh";
const REMOVED_WORKING_DIRECTORY: &str = "removed-working-directory";
const ENTER_REMOVE_AND_EXEC_SCRIPT: &str =
    "directory=$1; shift; cd \"$directory\" && rmdir \"$directory\" && exec \"$@\"";

/// Runs the bridge with a working directory that was removed after the bridge's shell entered it.
fn run_bridge_from_a_removed_directory(fixture: &Fixture, words: &[&str]) -> io::Result<Output> {
    let removed_directory = fixture.root.join(REMOVED_WORKING_DIRECTORY);
    fs::create_dir(&removed_directory)?;
    let bridge = fixture.bridge();
    let mut shell = Command::new(SHELL);
    shell.env_clear();
    for (name, value) in bridge.get_envs() {
        if let Some(value) = value {
            shell.env(name, value);
        }
    }
    shell
        .args(["-c", ENTER_REMOVE_AND_EXEC_SCRIPT, SHELL])
        .arg(&removed_directory)
        .arg(BRIDGE)
        .args(words)
        .current_dir(&fixture.root)
        .output_within(COMMAND_ENDS_WITHIN)
}

const START_REFUSED_EXIT_CODE: i32 = 1;
const EARLIER_BRIDGE_LEFTOVER: &str = "left by a bridge that died while writing";

#[test]
fn spec_3_12_the_binary_runs_without_a_home_where_its_own_directories_are_named() {
    let fixture = Fixture::new().unwrap();

    let output = fixture
        .bridge()
        .env_remove("HOME")
        .args(["run", &exited_harness_pid().unwrap(), "--no-debug"])
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();

    assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
    assert_eq!(output.status.code(), Some(0));
}

/// The digits of a secret, as a line writes them.
const SECRET_DIGITS: &str = "6e7a1cdd29b0b78fd13af4c5598feff4ef2a97166e3ca6f2e4fbfccd80505bf1";
/// How many characters of a secret's text in a row count as a part of it.
const SECRET_PART_LENGTH: usize = 12;

/// The text that hands over the member's key of the digits.
fn key_of_the_digits(digits: &str) -> String {
    format!("{MEMBER_KEY_PREFIX}{digits}")
}

/// The secret as the text of a member's key.
fn member_key() -> String {
    key_of_the_digits(SECRET_DIGITS)
}

/// Whether the text holds a part of the secret, in either case.
fn holds_a_part_of_the_secret(text: &[u8]) -> bool {
    text.to_ascii_lowercase()
        .windows(SECRET_PART_LENGTH)
        .any(|told| {
            SECRET_DIGITS
                .as_bytes()
                .windows(SECRET_PART_LENGTH)
                .any(|part| part == told)
        })
}

/// Requires that the output holds no part of the secret, in either case.
fn assert_no_part_of_the_secret_is_told(output: &Output, context: &str) {
    for stream in [&output.stdout, &output.stderr] {
        assert!(!holds_a_part_of_the_secret(stream), "{context}");
    }
}

#[test]
fn session_from_what_it_is_handed_decision_6_a_secret_line_in_any_variable_is_told_nowhere_and_refuses_the_run_and_the_doctor_by_its_name()
 {
    let harness_pid = exited_harness_pid().unwrap();
    let invitation = format!("estafette-invite-1:0103{SECRET_DIGITS}");
    for variable in VARIABLES.map(Variable::name) {
        for (text, name) in [
            (&invitation, "an invitation"),
            (&invitation.to_ascii_uppercase(), "an invitation"),
            (&member_key(), "a member's key"),
        ] {
            for words in [
                &["doctor"][..],
                &["run", &harness_pid],
                &["run", &harness_pid, "--no-debug"],
            ] {
                let fixture = Fixture::new().unwrap();

                let output = fixture
                    .bridge()
                    .env(variable, text)
                    .args(words)
                    .output_within(COMMAND_ENDS_WITHIN)
                    .unwrap();

                let context = format!("{variable} {words:?}");
                assert_no_part_of_the_secret_is_told(&output, &context);
                let is_a_key_in_its_own_variable =
                    variable == Variable::MemberKey.name() && *text == member_key();
                if VARIABLES_WITH_ANOTHER_RULE.contains(&variable) || is_a_key_in_its_own_variable {
                    continue;
                }
                assert_eq!(
                    output.status.code(),
                    Some(START_REFUSED_EXIT_CODE),
                    "{context}"
                );
                let told = String::from_utf8(output.stderr).unwrap();
                assert!(
                    told.starts_with(&format!("{variable} holds {name} where ")),
                    "{context}: {told}"
                );
                assert_eq!(told.lines().count(), 1, "{context}: {told}");
                assert!(!fixture.data_home().exists(), "{context}");
                assert!(
                    !fixture.root.join(common::CONFIG_HOME).exists(),
                    "{context}"
                );
            }
        }
    }
}

/// What the stand-in for `ps` notes where it was given a member key, whose value it writes nowhere.
#[cfg(target_os = "macos")]
const MARK_OF_A_GIVEN_KEY: &str = "key given";
#[cfg(target_os = "macos")]
const STAND_INS_DIRECTORY: &str = "stand-ins";
/// The name under which the bridge looks for the program that lists processes, and where the system keeps it.
#[cfg(target_os = "macos")]
const PROCESS_LISTER: &str = "ps";
#[cfg(target_os = "macos")]
const SYSTEM_PROCESS_LISTER: &str = "/bin/ps";
/// What the stand-in adds to its own path to name its note.
#[cfg(target_os = "macos")]
const NOTE_EXTENSION: &str = "given";

/// Writes a stand-in for `ps` that notes beside itself whether it was given a member key, and gives its directory and that note.
#[cfg(target_os = "macos")]
fn ps_that_notes_the_key_it_is_given(fixture: &Fixture) -> io::Result<(PathBuf, PathBuf)> {
    ps_that_notes(
        fixture,
        &format!("${{{}+{MARK_OF_A_GIVEN_KEY}}}", Variable::MemberKey.name()),
    )
}

/// Writes a stand-in for `ps` that notes beside itself, at each run, a line of what the shell makes of the words, and gives its directory and that note.
#[cfg(target_os = "macos")]
fn ps_that_notes(fixture: &Fixture, words: &str) -> io::Result<(PathBuf, PathBuf)> {
    let directory = fixture.root.join(STAND_INS_DIRECTORY);
    fs::create_dir(&directory)?;
    let program = directory.join(PROCESS_LISTER);
    let note = program.with_extension(NOTE_EXTENSION);
    fs::write(
        &program,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"{words}\" >>\"$0.{NOTE_EXTENSION}\"\nexec {SYSTEM_PROCESS_LISTER} \"$@\"\n",
        ),
    )?;
    fs::set_permissions(&program, fs::Permissions::from_mode(EXECUTABLE_FILE_MODE))?;
    fs::write(&note, "")?;
    Ok((directory, note))
}

/// Point 5: the `ps` a serving bridge and its doctor start is given no member key, and neither output nor trace holds it.
#[cfg(target_os = "macos")]
#[test]
fn a_key_is_handed_in_point_5_what_the_bridge_starts_gets_no_member_key_and_the_bridge_tells_none()
{
    let fixture = Fixture::new().unwrap();
    let (stand_ins, note) = ps_that_notes_the_key_it_is_given(&fixture).unwrap();
    let bridge_handed_the_key = |words: &[&str]| {
        let mut bridge = fixture.bridge();
        bridge
            .env("PATH", &stand_ins)
            .env(Variable::MemberKey.name(), member_key())
            .args(words);
        bridge
    };
    let mut harness = live_harness(&fixture).unwrap();
    let mut watch = GrowthWatch::of_path(&note).unwrap();
    let bridge = fixture
        .started_bridge(
            bridge_handed_the_key(&["run", &harness.id().to_string()])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped()),
        )
        .unwrap();
    let noted = first_found_as_files_grow(
        &mut watch,
        BRIDGE_START_DEADLINE,
        Instant::now,
        || {},
        |_watch| (!fs::read(&note).unwrap().is_empty()).then_some(()),
    );
    assert!(
        noted.is_ok(),
        "the bridge ran no ps within {BRIDGE_START_DEADLINE:?}"
    );
    close_standard_input(&mut harness);
    let harness_ended = harness.exit_within(COMMAND_ENDS_WITHIN).unwrap();
    assert!(harness_ended.is_some(), "the harness outlived its input");
    let served = output_of_a_started_program(bridge, COMMAND_ENDS_WITHIN).unwrap();
    let doctor = bridge_handed_the_key(&["doctor"])
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();

    let keys_given = fs::read_to_string(&note).unwrap();
    assert!(!keys_given.contains(MARK_OF_A_GIVEN_KEY), "{keys_given}");
    assert_eq!(served.status.code(), Some(0));
    assert_no_part_of_the_secret_is_told(&served, "run");
    assert_no_part_of_the_secret_is_told(&doctor, "doctor");
    let traces = fixture.traces_directory().unwrap();
    assert!(!bridge_events_lines(&traces).unwrap().is_empty());
    for trace in fs::read_dir(&traces).unwrap() {
        let trace = trace.unwrap().path();
        assert!(
            !holds_a_part_of_the_secret(&fs::read(&trace).unwrap()),
            "{}",
            trace.display()
        );
    }
}

const BRIDGE_SOURCES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
/// The one source file of the bridge in which the search finds what it reads for.
const HOME_OF_THE_COMMAND: &str = "child_command.rs";
/// How often the search finds it there: at the import and at the one call.
const WRITINGS_IN_THE_HOME_OF_THE_COMMAND: usize = 2;
const CALL_THAT_MAKES_A_COMMAND: &str = "Command::new";
const PATH_OF_THE_COMMAND: &str = "process::Command";
const OPENING_OF_GROUPED_PROCESS_IMPORTS: &str = "process::{";
const CLOSING_OF_A_GROUP: char = '}';
const COMMAND_TYPE: &str = "Command";

/// How often the source writes `Command::new`, `process::Command`, or `Command` within `process::{…}`.
fn writings_of_the_command(source: &str) -> usize {
    let grouped_imports = source
        .split(OPENING_OF_GROUPED_PROCESS_IMPORTS)
        .skip(1)
        .filter_map(|after_the_opening| after_the_opening.split(CLOSING_OF_A_GROUP).next())
        .filter(|group| group.contains(COMMAND_TYPE));
    source
        .matches(CALL_THAT_MAKES_A_COMMAND)
        .chain(source.matches(PATH_OF_THE_COMMAND))
        .chain(grouped_imports)
        .count()
}

/// Point 5: reads each source of the bridge for `Command::new`, `process::Command` and `Command` within `process::{…}`, and finds them in one file alone.
#[test]
fn a_key_is_handed_in_point_5_the_search_for_command_new_and_process_command_finds_one_source_of_the_bridge()
 {
    let sources = Path::new(BRIDGE_SOURCES);

    let writing: BTreeMap<PathBuf, usize> = rust_sources_beneath(sources)
        .unwrap()
        .into_iter()
        .map(|source| {
            let writings = writings_of_the_command(&fs::read_to_string(&source).unwrap());
            (
                source.strip_prefix(sources).unwrap().to_path_buf(),
                writings,
            )
        })
        .filter(|(_, writings)| *writings > 0)
        .collect();

    assert_eq!(
        writing,
        BTreeMap::from([(
            PathBuf::from(HOME_OF_THE_COMMAND),
            WRITINGS_IN_THE_HOME_OF_THE_COMMAND
        )]),
        "start a process through `command_without_what_is_withheld` alone, so that none gets what was handed to the session"
    );
}

const SHIPPED_PLUGIN_SCRIPT: &str = include_str!("../plugin/estafette.sh");
/// What opens the list of ways at the end of the plugin's script.
const OPENING_OF_THE_WAYS: &str = "case \"$1\" in";
const END_OF_AN_ARM: &str = ";;";
const COMMENT_SIGN: char = '#';
/// The label of the arm that takes what no other arm does, which names no way.
const ANY_OTHER_WAY: &str = "*";
const SERVER_WAY: &str = "server";
/// The programs the plugin's script calls, each of which a stand-in takes the place of.
const PROGRAMS_OF_THE_PLUGIN_SCRIPT: [&str; 15] = [
    "awk",
    "cat",
    ESTAFETTE_PROGRAM,
    BRIDGE_PROGRAM,
    "find",
    "grep",
    "mkdir",
    "mv",
    PROCESS_LIST_PROGRAM,
    "rm",
    "sed",
    "sha256sum",
    "shasum",
    BOOT_MARK_PROGRAM,
    "tr",
];
const PROCESS_LIST_PROGRAM: &str = "ps";
/// Reads every file as the system's `cat` does but the status file of a process, as on a machine that has none.
const CAT_WHERE_NO_PROCESS_HAS_A_STATUS_FILE: &str =
    "#!/bin/sh\ncase \"$1\" in /proc/*/stat) exit 1 ;; esac\nexec /bin/cat \"$@\"\n";
const STAND_IN_FOR_CAT: &str = "cat-of-a-stand-in";
/// The program that tells on a Mac by which mark its present start is known.
const BOOT_MARK_PROGRAM: &str = "sysctl";
/// Tells a made-up mark of the machine's start, whatever it is asked, since a system may have no such program where programs are looked for.
const TELLS_A_BOOT_MARK: &str = "#!/bin/sh\necho 6f1c0a52-1d3b-4f7e-9c04-2b8a5d9e7f10\n";
const STAND_IN_FOR_A_BOOT_MARK: &str = "boot-mark-of-a-stand-in";
/// Those of them that make the digest of an invitation, the second started only where the first is absent.
const PROGRAMS_THAT_MAKE_A_DIGEST: [&str; 2] = ["sha256sum", "shasum"];
const STAND_IN_FOR_A_DIGEST: &str = "digest-of-a-stand-in";
/// Answers a word drawn from what it reads, whatever it is asked, since a system may lack either program that makes a digest.
const MAKES_A_DIGEST: &str = "#!/bin/sh\nexec /usr/bin/cksum\n";
/// What a stand-in hands its run on to where the program it stands for is not to run.
const A_PROGRAM_THAT_DOES_NOTHING: &str = "true";
const STARTED_PROGRAMS_NOTE: &str = "programs-started";
const PROGRAMS_GIVEN_THE_KEY_NOTE: &str = "programs-given-the-key";
/// The file in the home directory against which a stand-in compares the key it was given.
const KEY_HANDED_IN_FILE: &str = "key-handed-in";
const SESSION_AFTER_A_CLEAR: &str = "0b1c2d3e-4f50-4617-8293-a4b5c6d7e8f9";
/// Each way of the plugin's script, in an order in which each finds what an earlier one left, with the session Claude Code runs it for and the input it hands it.
const WAYS_OF_THE_PLUGIN_SCRIPT: [(&str, &str, &str); 9] = [
    ("bridge", SESSION, ""),
    ("tell-why-no-bridge-starts", SESSION, ""),
    ("tell-why-no-server-starts", SESSION, ""),
    (
        "keep-the-name-of-a-join",
        SESSION,
        r#"{"tool_input":{"name":"anna","card":"/cards/anna.card.md"},"tool_response":[{"type":"text","text":"{\"joined\":\"anna\"}"}]}"#,
    ),
    (SERVER_WAY, SESSION, ""),
    ("enter-a-session", SESSION, r#"{"source":"resume"}"#),
    ("tell-of-messages-before-a-compaction", SESSION, ""),
    ("leave-a-session", SESSION, ""),
    (
        "enter-a-session",
        SESSION_AFTER_A_CLEAR,
        r#"{"source":"clear"}"#,
    ),
];

/// The programs of the plugin's script on a machine that has, of those that make a digest, the one given alone.
fn programs_of_the_plugin_script_beside(digest: &str) -> impl Iterator<Item = &'static str> {
    PROGRAMS_OF_THE_PLUGIN_SCRIPT
        .into_iter()
        .filter(move |program| *program == digest || !PROGRAMS_THAT_MAKE_A_DIGEST.contains(program))
}

/// Where the system keeps the program.
fn system_program(name: &str) -> io::Result<PathBuf> {
    std::env::split_paths(SYSTEM_PROGRAMS_PATH)
        .map(|directory| directory.join(name))
        .find(|program| program.exists())
        .ok_or_else(|| io::Error::other(format!("no {name} in {SYSTEM_PROGRAMS_PATH}")))
}

/// Installs under the name a stand-in that notes its start, notes its arguments too where anything in its environment holds the made-up key, with whether the key variable holds the very value handed in, and hands the run on.
fn install_stand_in(fixture: &Fixture, name: &str, hands_on_to: &Path) -> io::Result<()> {
    install_program(
        fixture,
        name,
        &format!(
            "#!/bin/sh\n\
             printf '%s\\n' '{name}' >>\"$HOME/{STARTED_PROGRAMS_NOTE}\"\n\
             if /usr/bin/env | /usr/bin/grep -qF -- '{SECRET_DIGITS}'; then\n\
             if printf '%s' \"${{{}-}}\" | /usr/bin/cmp -s - \"$HOME/{KEY_HANDED_IN_FILE}\"; then value=same; else value=other; fi\n\
             printf '%s: %s\\n' \"{name} $*\" \"$value\" >>\"$HOME/{PROGRAMS_GIVEN_THE_KEY_NOTE}\"\n\
             fi\n\
             [ \"{name} $*\" != 'estafette help mcp' ] || printf '      --name <NAME>\\n          unless ESTAFETTE_KEY hands the key\\n      --keeper <PATH>\\n      --card <PATH>\\n'\n\
             exec '{}' \"$@\"\n",
            Variable::MemberKey.name(),
            hands_on_to.display()
        ),
    )
}

/// Writes down the key handed in, against which each stand-in compares the one it is given.
fn tell_the_stand_ins_of_the_key(fixture: &Fixture, handed_in: &str) -> io::Result<()> {
    let note = fixture
        .root
        .join(common::HOME_DIRECTORY)
        .join(KEY_HANDED_IN_FILE);
    fs::write(note, handed_in)
}

/// Gives a directory to serve as the whole `PATH`: a stand-in for each program, `estafette` and the bridge doing nothing and the keeper being the real one, beside the shell that runs the script.
fn search_path_of_stand_ins(
    fixture: &Fixture,
    shell: &str,
    programs: &[&str],
) -> io::Result<PathBuf> {
    let directory = installed_programs_of(fixture)?;
    for &name in programs {
        let hands_on_to = match name {
            ESTAFETTE_PROGRAM | BRIDGE_PROGRAM => system_program(A_PROGRAM_THAT_DOES_NOTHING)?,
            KEEPER_PROGRAM => Fixture::keeper_path(),
            digest if PROGRAMS_THAT_MAKE_A_DIGEST.contains(&digest) => {
                install_program(fixture, STAND_IN_FOR_A_DIGEST, MAKES_A_DIGEST)?;
                directory.join(STAND_IN_FOR_A_DIGEST)
            }
            "cat" => {
                install_program(
                    fixture,
                    STAND_IN_FOR_CAT,
                    CAT_WHERE_NO_PROCESS_HAS_A_STATUS_FILE,
                )?;
                directory.join(STAND_IN_FOR_CAT)
            }
            BOOT_MARK_PROGRAM => {
                install_program(fixture, STAND_IN_FOR_A_BOOT_MARK, TELLS_A_BOOT_MARK)?;
                directory.join(STAND_IN_FOR_A_BOOT_MARK)
            }
            _ => system_program(name)?,
        };
        install_stand_in(fixture, name, &hands_on_to)?;
    }
    std::os::unix::fs::symlink(system_program(shell)?, directory.join(shell))?;
    Ok(directory)
}

/// The lines the stand-ins wrote into the note since it was last taken.
fn lines_taken_from(fixture: &Fixture, note: &str) -> io::Result<Vec<String>> {
    let note = fixture.root.join(common::HOME_DIRECTORY).join(note);
    let lines = match fs::read_to_string(&note) {
        Ok(text) => text.lines().map(str::to_owned).collect(),
        Err(source) if source.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(source) => return Err(source),
    };
    fs::write(&note, "")?;
    Ok(lines)
}

/// The ways a script lists: what stands before the first `)` of each arm of its last `case` on its first argument, parted at `|`, with `*` left out.
fn ways_listed_by(script: &str) -> BTreeSet<&str> {
    let pieces = script
        .rsplit_once(OPENING_OF_THE_WAYS)
        .map_or("", |(_, ways)| ways)
        .lines()
        .flat_map(|line| line.split_inclusive(END_OF_AN_ARM));
    let mut ways = BTreeSet::new();
    let mut cases_open_within = 0_usize;
    let mut an_arm_begins = true;
    for piece in pieces {
        let (mut words, ends_an_arm) = piece
            .strip_suffix(END_OF_AN_ARM)
            .map_or((piece, false), |words| (words, true));
        if an_arm_begins
            && !words.trim_start().starts_with(COMMENT_SIGN)
            && let Some((label, body)) = words.split_once(')')
        {
            ways.extend(
                label
                    .split('|')
                    .map(|way| way.trim().trim_start_matches('(').trim_start())
                    .filter(|way| *way != ANY_OTHER_WAY),
            );
            an_arm_begins = false;
            words = body;
        }
        match words.split_whitespace().next() {
            Some("case") if !words.contains("esac") => {
                cases_open_within = cases_open_within.saturating_add(1);
            }
            Some("esac") => match cases_open_within.checked_sub(1) {
                Some(still_open) => cases_open_within = still_open,
                None => break,
            },
            Some(_) | None => {}
        }
        an_arm_begins |= ends_an_arm && cases_open_within == 0;
    }
    ways
}

/// The command line of every hook the file of hooks or settings holds.
fn lines_of_the_hooks(file: &Value) -> impl Iterator<Item = &str> {
    file.pointer("/hooks")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(serde_json::Map::values)
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(|group| group.get("hooks").and_then(Value::as_array))
        .flatten()
        .filter_map(|hook| hook.get("command").and_then(Value::as_str))
}

/// A script that writes the ways of its last `case` in every manner the shell takes, after an earlier `case` whose way is none of its ways.
const SCRIPT_OF_EVERY_MANNER: &str = r#"
case "$1" in an-earlier-case) ;; esac
case "$1" in
server)
  case "$2" in
  *'x'*) echo ;;
  inner-second) echo ;;
  esac
  ;;
# a comment (with brackets) that stands before a way
on-one-line) rm -rf "$names_directory" ;;
with_2_digits)
  echo
  ;;
first | second) echo ;; third) echo ;;
(in-brackets) ;;
with-a-case-on-its-line) case "$2" in inner) echo ;; esac ;;
with-a-case-after-its-label) case "$2" in
  inner) echo ;;
  esac ;;
*) echo ;;
esac
"#;

/// Order of 02:16, requirement 1: every way of a script's last `case` is read, however its line is written.
#[test]
fn a_key_is_handed_in_point_5_every_way_of_a_script_is_read_however_its_line_is_written() {
    assert_eq!(
        ways_listed_by(SCRIPT_OF_EVERY_MANNER),
        BTreeSet::from([
            "server",
            "on-one-line",
            "with_2_digits",
            "first",
            "second",
            "third",
            "in-brackets",
            "with-a-case-on-its-line",
            "with-a-case-after-its-label",
        ])
    );
}

/// The way as Claude Code runs it: the server by the plugin's own words, every other by the hook that names it.
fn command_of_the_way(fixture: &Fixture, way: &str) -> io::Result<Command> {
    if way == SERVER_WAY {
        return plugin_server(fixture);
    }
    let hooks: Value = serde_json::from_str(SHIPPED_PLUGIN_HOOKS)?;
    let words_of_the_way = format!("estafette.sh\" {way} ");
    lines_of_the_hooks(&hooks)
        .find(|line| format!("{line} ").contains(&words_of_the_way))
        .map(|line| plugin_command(fixture, line))
        .ok_or_else(|| io::Error::other(format!("no hook runs the way {way}")))
}

/// Point 5: of all that the ways of the plugin's script start, the server alone is given the member key, and the keeper that the server is told of is not started by them.
#[test]
fn a_key_is_handed_in_point_5_of_all_that_the_plugins_script_starts_the_server_alone_gets_the_member_key()
 {
    assert_eq!(
        ways_listed_by(SHIPPED_PLUGIN_SCRIPT),
        WAYS_OF_THE_PLUGIN_SCRIPT.map(|(way, ..)| way).into(),
        "give each way of the script its line in the list of this test"
    );
    for digest in PROGRAMS_THAT_MAKE_A_DIGEST {
        let fixture = Fixture::new().unwrap();
        let programs: Vec<&str> = programs_of_the_plugin_script_beside(digest).collect();
        let search_path = search_path_of_stand_ins(&fixture, SHELL, &programs).unwrap();
        let does_nothing = system_program(A_PROGRAM_THAT_DOES_NOTHING).unwrap();
        install_stand_in(&fixture, KEEPER_PROGRAM, &does_nothing).unwrap();
        let input = fixture.root.join(HOOK_INPUT_FILE);
        let handed_in_key = format!("{} 'a quote\" and\na line end\n", member_key());
        tell_the_stand_ins_of_the_key(&fixture, &handed_in_key).unwrap();
        let mut started = BTreeSet::new();

        for (way, session, handed_in) in WAYS_OF_THE_PLUGIN_SCRIPT {
            fs::write(&input, handed_in).unwrap();
            let mut command = command_of_the_way(&fixture, way).unwrap();
            command
                .env("PATH", &search_path)
                .env(Variable::MemberKey.name(), &handed_in_key)
                .env(INVITATION_VARIABLE, AN_INVITATION)
                .env(SESSION_ID, session)
                .env(PLUGIN_DATA, fixture.root.join("plugin-data"))
                .stdin(fs::File::open(&input).unwrap());
            let ended = command.ended_within(COMMAND_ENDS_WITHIN).unwrap();

            assert!(
                ended.status.success() && ended.stderr.is_empty(),
                "{way} beside {digest}: {ended:?}"
            );
            let started_by_the_way = lines_taken_from(&fixture, STARTED_PROGRAMS_NOTE).unwrap();
            assert!(!started_by_the_way.is_empty(), "{way} started nothing");
            started.extend(started_by_the_way);
            let given_the_key: &[String] = if way == SERVER_WAY {
                &[format!(
                    "estafette mcp --keeper {} --name anna --card /cards/anna.card.md: same",
                    search_path.join(KEEPER_PROGRAM).display()
                )]
            } else {
                &[]
            };
            assert_eq!(
                lines_taken_from(&fixture, PROGRAMS_GIVEN_THE_KEY_NOTE).unwrap(),
                given_the_key,
                "{way} beside {digest}"
            );
        }

        assert_eq!(
            started,
            programs.into_iter().map(str::to_owned).collect(),
            "beside {digest}"
        );
    }
}

const SHIPPED_HOOK_BY_HAND: &str = include_str!("../hooks/session-start.json");
/// The programs the hook written by hand starts.
const PROGRAMS_OF_THE_HOOK_BY_HAND: [&str; 1] = [BRIDGE_PROGRAM];

/// Point 5: the bridge that the hook written by hand starts is not given the member key.
#[test]
fn a_key_is_handed_in_point_5_the_hook_written_by_hand_starts_the_bridge_without_the_member_key() {
    let fixture = Fixture::new().unwrap();
    let search_path =
        search_path_of_stand_ins(&fixture, SHELL, &PROGRAMS_OF_THE_HOOK_BY_HAND).unwrap();
    let settings: Value = serde_json::from_str(SHIPPED_HOOK_BY_HAND).unwrap();

    for line in lines_of_the_hooks(&settings) {
        let mut hook = plugin_command(&fixture, line);
        hook.env("PATH", &search_path)
            .env(Variable::MemberKey.name(), member_key());
        let ended = hook.ended_within(COMMAND_ENDS_WITHIN).unwrap();

        assert!(
            ended.status.success() && ended.stderr.is_empty(),
            "{ended:?}"
        );
    }

    assert_eq!(
        lines_taken_from(&fixture, STARTED_PROGRAMS_NOTE).unwrap(),
        PROGRAMS_OF_THE_HOOK_BY_HAND
    );
    assert_eq!(
        lines_taken_from(&fixture, PROGRAMS_GIVEN_THE_KEY_NOTE).unwrap(),
        Vec::<String>::new()
    );
}

/// The card script at the place the plugin ships it under.
const LINK_CARD: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/plugin/skills/transport/scripts/link-card"
);
const SHELL_OF_LINK_CARD: &str = "bash";
/// The programs `link-card` starts, each of which a stand-in takes the place of.
const PROGRAMS_OF_LINK_CARD: [&str; 11] = [
    "awk",
    "basename",
    "cp",
    "dirname",
    KEEPER_PROGRAM,
    "grep",
    "mktemp",
    "mv",
    "readlink",
    "rm",
    "tr",
];

/// Point 5: no program that `link-card` starts for a first link is given the member key.
#[test]
fn a_key_is_handed_in_point_5_nothing_that_link_card_starts_gets_the_member_key() {
    let fixture = Fixture::new().unwrap();
    fixture
        .type_to_the_keeper(&["network", "create", NETWORK])
        .unwrap();
    let card = fixture.root.join(CARD).with_extension("yaml");
    fs::write(&card, format!("member: {CARD}\n")).unwrap();
    let search_path =
        search_path_of_stand_ins(&fixture, SHELL_OF_LINK_CARD, &PROGRAMS_OF_LINK_CARD).unwrap();

    let ended = Command::new(LINK_CARD)
        .arg(&card)
        .env_clear()
        .env("PATH", &search_path)
        .env("HOME", fixture.root.join(common::HOME_DIRECTORY))
        .env("XDG_CONFIG_HOME", fixture.root.join(common::CONFIG_HOME))
        .env("XDG_DATA_HOME", fixture.data_home())
        .env("TMPDIR", fixture.temporary_directory())
        .env(Variable::MemberKey.name(), member_key())
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();

    assert!(ended.status.success(), "{ended:?}");
    let started = lines_taken_from(&fixture, STARTED_PROGRAMS_NOTE).unwrap();
    assert!(
        started.iter().any(|program| program == KEEPER_PROGRAM),
        "{started:?}"
    );
    assert_eq!(
        lines_taken_from(&fixture, PROGRAMS_GIVEN_THE_KEY_NOTE).unwrap(),
        Vec::<String>::new()
    );
}

/// Point 5: each list of programs that a test gives stand-ins for holds what its script calls and no more, on every system alike.
#[test]
fn a_key_is_handed_in_point_5_each_list_of_programs_is_what_its_script_calls() {
    let settings: Value = serde_json::from_str(SHIPPED_HOOK_BY_HAND).unwrap();
    let hook_by_hand = lines_of_the_hooks(&settings).collect::<Vec<_>>().join("\n");
    let link_card = fs::read_to_string(LINK_CARD).unwrap();
    let scripts: [(&str, Vec<&str>); 3] = [
        (
            SHIPPED_PLUGIN_SCRIPT,
            PROGRAMS_OF_THE_PLUGIN_SCRIPT.to_vec(),
        ),
        (&hook_by_hand, PROGRAMS_OF_THE_HOOK_BY_HAND.to_vec()),
        (&link_card, PROGRAMS_OF_LINK_CARD.to_vec()),
    ];

    for (script, listed) in scripts {
        assert_eq!(
            listed
                .iter()
                .map(ToString::to_string)
                .collect::<BTreeSet<_>>(),
            programs_called_by(script),
            "list each program that this script calls: {}",
            script.lines().take(2).collect::<Vec<_>>().join(" ")
        );
    }
}

/// A script that calls a program of a name of its own in every place where the shell begins a command, beside words that only look like calls.
const SCRIPT_THAT_CALLS_IN_EVERY_PLACE: &str = r#"#!/bin/sh
# in-a-comment | in-a-comment
first; second && third || fourth | fifth &
x=1 after-an-assignment word >file 2>&1 </dev/null
y=$(in-a-substitution "$(in-a-nested-one)") z="${1:-$(in-braces "${2#*')"'}")}"
if ! in-a-condition; then in-a-branch; elif in-another; then :; else in-the-last; fi
while in-a-loop; do in-its-body; done <"$(in-a-redirection)"
for word in not-called; do printf '%s' "$word"; done
a_function() { in-a-function; } 2>/dev/null
(in-brackets; a_function) 2>/dev/null
{ in-braces-of-commands; }
carried-on \
  to-the-next-line
case "$1" in
not-a-call | 'nor (this)') in-an-arm ;;
nor-this) case $2 in inner) in-an-inner-arm ;; esac ;;
*) [[ $1 =~ ^(a|b)$ && -n $2 ]] || n=$((n + (2 * 3))) ;;
esac
awk '{ in_a_quote | "also" }' "a word; not-a-call"
nohup after-nohup; exec -a name; command -v asked-after >/dev/null
exec after-exec
"#;

/// Reads the calls of a script in every place where a command begins.
#[test]
fn every_program_a_script_calls_is_read_wherever_the_call_stands() {
    assert_eq!(
        programs_called_by(SCRIPT_THAT_CALLS_IN_EVERY_PLACE),
        [
            "after-an-assignment",
            "after-exec",
            "after-nohup",
            "awk",
            "carried-on",
            "fifth",
            "first",
            "fourth",
            "in-a-branch",
            "in-a-condition",
            "in-a-function",
            "in-a-loop",
            "in-a-nested-one",
            "in-a-redirection",
            "in-a-substitution",
            "in-an-arm",
            "in-an-inner-arm",
            "in-another",
            "in-braces",
            "in-braces-of-commands",
            "in-brackets",
            "in-its-body",
            "in-the-last",
            "nohup",
            "second",
            "third",
        ]
        .map(str::to_owned)
        .into()
    );
}

const GUIDE: &str = include_str!("../../../guide/README.md");
const OPENING_OF_A_JSON_BLOCK: &str = "```json\n";
const CLOSING_OF_A_BLOCK: &str = "```";

/// The settings that the text gives in a block and that name the bridge.
fn settings_that_hook_the_bridge(text: &str) -> serde_json::Result<Vec<Value>> {
    text.split(OPENING_OF_A_JSON_BLOCK)
        .skip(1)
        .filter_map(|after_the_opening| after_the_opening.split(CLOSING_OF_A_BLOCK).next())
        .filter(|block| block.contains(BRIDGE_PROGRAM))
        .map(serde_json::from_str)
        .collect()
}

/// Order of 02:16, requirement 3: the guide gives the hook by hand as it ships.
#[test]
fn a_key_is_handed_in_point_5_the_guide_gives_the_hook_by_hand_as_it_ships() {
    assert_eq!(
        settings_that_hook_the_bridge(GUIDE).unwrap(),
        [serde_json::from_str::<Value>(SHIPPED_HOOK_BY_HAND).unwrap()]
    );
}

#[test]
fn spec_3_12_the_binary_prints_the_help_of_run_though_its_working_directory_was_removed() {
    let fixture = Fixture::new().unwrap();

    let output = run_bridge_from_a_removed_directory(&fixture, &["run", "--help"]).unwrap();

    let errors = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(0), "{errors}");
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .starts_with("usage: estafette-bridge-claude run"),
        "{errors}"
    );
}

#[test]
fn spec_3_12_a_staging_file_left_by_an_earlier_bridge_never_fails_the_count_write_of_a_later_one() {
    let fixture = Fixture::new().unwrap();
    let harness_pid = exited_harness_pid().unwrap();
    let count_file = dropped_frames_path(
        &fixture.temporary_directory(),
        Pid(harness_pid.parse().unwrap()),
    );
    let (mut leftover, _) =
        create_unique_temporary_file(&count_file, OWNER_ONLY_FILE_MODE).unwrap();
    leftover
        .write_all(EARLIER_BRIDGE_LEFTOVER.as_bytes())
        .unwrap();

    let output = run_bridge(&fixture, &["run", &harness_pid, "--no-debug"]).unwrap();

    let errors = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(0), "{errors}");
    assert!(
        !errors.contains(DROPPED_FRAME_COUNT_NOT_WRITTEN),
        "{errors}"
    );
    assert_eq!(fs::read_to_string(&count_file).unwrap(), "0 0 0");
}

const WINDOW_ENDS_WALL_MS: u64 = 1_763_400_000_123;
const BRIDGE_RUN_STAMP: &str = "20251117T172000Z";
const BRIDGE_RUN_HEX: &str = "a1b2c3d4e5f60718";
const MEMBER_RUN: &str = "20251117T172000Z-0718a1b2c3d4e5f6-estafette";
const SIZED_AHEAD_ZEROS: [u8; 64] = [0; 64];
const LATER_BY_MS: u64 = 1000;

fn bridge_run() -> String {
    format!("{BRIDGE_RUN_STAMP}-{BRIDGE_RUN_HEX}-bridge")
}

fn events_line(event: &str, wall_ms: u64) -> String {
    format!(
        "{{\"v\":3,\"run\":\"{BRIDGE_RUN_HEX}\",\"n\":0,\"mono_ms\":0,\"wall_ms\":{wall_ms},\"event\":\"{event}\"}}\n"
    )
}

fn write_events_file(path: &Path, lines: &[String]) -> io::Result<()> {
    fs::write(
        path,
        [lines.concat().as_bytes(), &SIZED_AHEAD_ZEROS].concat(),
    )
}

#[test]
fn observability_decision_13_the_bridge_lab_window_ends_on_a_bridge_alive_line_stamped_at_or_after_its_end_and_on_no_other_line()
 {
    let fixture = Fixture::new().unwrap();
    let traces = fixture.traces_directory().unwrap();
    fs::create_dir_all(&traces).unwrap();
    let window_ends = UNIX_EPOCH
        .checked_add(Duration::from_millis(WINDOW_ENDS_WALL_MS))
        .unwrap();
    let after_the_end = WINDOW_ENDS_WALL_MS.checked_add(LATER_BY_MS).unwrap();
    let before_the_end = WINDOW_ENDS_WALL_MS.checked_sub(1).unwrap();
    let bridge_events = traces.join(events_trace_file_name(&bridge_run()));
    let lines_before_the_end = [
        events_line("process.started", before_the_end),
        events_line(BRIDGE_ALIVE_EVENT, before_the_end),
        events_line("notice.written", after_the_end),
    ];
    write_events_file(&bridge_events, &lines_before_the_end).unwrap();
    write_events_file(
        &traces.join(events_trace_file_name(MEMBER_RUN)),
        &[events_line(BRIDGE_ALIVE_EVENT, after_the_end)],
    )
    .unwrap();

    assert!(!bridge_alive_line_stamped_from(&traces, window_ends).unwrap());

    write_events_file(
        &bridge_events,
        &[
            lines_before_the_end.concat(),
            events_line(BRIDGE_ALIVE_EVENT, WINDOW_ENDS_WALL_MS),
        ],
    )
    .unwrap();

    assert!(bridge_alive_line_stamped_from(&traces, window_ends).unwrap());
}

const GENERATED_WINDOW_CASES: usize = 200;
const LINES_PER_GENERATED_FILE: usize = 6;
const LONGEST_STAMP_OFFSET_MS: u64 = 2;
const MINIMUM_SEEDS_OF_EACH_OUTCOME: usize = 20;
const BRIDGE_STARTED_EVENT: &str = "process.started";
const NOTICE_WRITTEN_EVENT: &str = "notice.written";
const SIDES_OF_THE_WINDOW_END: u64 = 2;
const EVENTS_AROUND_THE_WINDOW: [&str; 3] = [
    BRIDGE_STARTED_EVENT,
    BRIDGE_ALIVE_EVENT,
    NOTICE_WRITTEN_EVENT,
];

fn generated_lines_around_the_window_end(seed: usize) -> Vec<(&'static str, u64)> {
    let mut state = u64::try_from(seed).unwrap_or(0);
    let offset_choices = usize::try_from(
        LONGEST_STAMP_OFFSET_MS
            .saturating_mul(SIDES_OF_THE_WINDOW_END)
            .saturating_add(1),
    )
    .unwrap_or(1);
    (0..LINES_PER_GENERATED_FILE)
        .map(|_| {
            let event = EVENTS_AROUND_THE_WINDOW
                .get(seeded::next_below(
                    &mut state,
                    EVENTS_AROUND_THE_WINDOW.len(),
                ))
                .copied()
                .unwrap_or(BRIDGE_ALIVE_EVENT);
            let offset = u64::try_from(seeded::next_below(&mut state, offset_choices)).unwrap_or(0);
            let wall_ms = WINDOW_ENDS_WALL_MS
                .saturating_sub(LONGEST_STAMP_OFFSET_MS)
                .saturating_add(offset);
            (event, wall_ms)
        })
        .collect()
}

#[test]
fn observability_decision_13_the_bridge_lab_window_ends_exactly_when_the_bridge_events_file_holds_an_alive_line_stamped_from_its_end()
 {
    let fixture = Fixture::new().unwrap();
    let traces = fixture.traces_directory().unwrap();
    fs::create_dir_all(&traces).unwrap();
    let window_ends = UNIX_EPOCH
        .checked_add(Duration::from_millis(WINDOW_ENDS_WALL_MS))
        .unwrap();
    write_events_file(
        &traces.join(events_trace_file_name(MEMBER_RUN)),
        &[events_line(
            BRIDGE_ALIVE_EVENT,
            WINDOW_ENDS_WALL_MS.saturating_add(LATER_BY_MS),
        )],
    )
    .unwrap();
    let bridge_events = traces.join(events_trace_file_name(&bridge_run()));
    let mut seeds_that_ended_the_window = 0;
    for seed in 0..GENERATED_WINDOW_CASES {
        let lines = generated_lines_around_the_window_end(seed);
        let rendered: Vec<String> = lines
            .iter()
            .map(|(event, wall_ms)| events_line(event, *wall_ms))
            .collect();
        write_events_file(&bridge_events, &rendered).unwrap();
        let ends_the_window = lines.iter().any(|(event, wall_ms)| {
            *event == BRIDGE_ALIVE_EVENT && *wall_ms >= WINDOW_ENDS_WALL_MS
        });

        assert_eq!(
            bridge_alive_line_stamped_from(&traces, window_ends).unwrap(),
            ends_the_window,
            "seed {seed}: {lines:?}"
        );
        seeds_that_ended_the_window += usize::from(ends_the_window);
    }
    let seeds_that_left_it_open =
        GENERATED_WINDOW_CASES.saturating_sub(seeds_that_ended_the_window);
    assert!(
        seeds_that_ended_the_window >= MINIMUM_SEEDS_OF_EACH_OUTCOME
            && seeds_that_left_it_open >= MINIMUM_SEEDS_OF_EACH_OUTCOME,
        "{seeds_that_ended_the_window} ended it, {seeds_that_left_it_open} left it open"
    );
}

const GROUP_OTHER_READABLE_DIRECTORY_MODE: u32 = 0o755;
const REFUSED_RUNTIME_DIRECTORY_EXIT_CODE: i32 = 1;
const BRIDGE_EXIT_DEADLINE: Duration = Duration::from_secs(10);
const DROPPED_FRAME_LINE_DEADLINE: Duration = Duration::from_secs(30);

fn runtime_directory_of(fixture: &Fixture) -> io::Result<PathBuf> {
    let user_id = fs::metadata(&fixture.root)?.uid();
    Ok(fixture
        .root
        .join("runtime")
        .join(format!("estafette-{user_id}")))
}

/// A program that ends with its standard input, standing in for a harness.
const STAND_IN_HARNESS: &str = "cat";

/// A program standing in for the harness, alive while its standard input stays open and until it is dropped.
fn live_harness(fixture: &Fixture) -> io::Result<StartedProgram> {
    StartedProgram::spawned(
        Command::new(STAND_IN_HARNESS)
            .stdin(Stdio::piped())
            .stdout(Stdio::null()),
        "the harness",
        &fixture.root.programs,
    )
}

/// The output of a bridge serving a harness that stays alive, which must end by itself within the deadline.
fn output_of_a_bridge_that_must_end_by_itself(fixture: &Fixture) -> io::Result<Output> {
    let harness = live_harness(fixture)?;
    let bridge = fixture.started_bridge(
        fixture
            .bridge()
            .args(["run", &harness.id().to_string(), "--no-debug"])
            .stdout(Stdio::null())
            .stderr(Stdio::piped()),
    )?;
    output_of_a_started_program(bridge, BRIDGE_EXIT_DEADLINE)
}

/// The exit status of a bridge whose session has ended, which it must reach within the deadline.
fn exit_status_of_a_bridge_that_must_end_by_itself(
    mut bridge: StartedProgram,
) -> io::Result<ExitStatus> {
    bridge.exit_within(BRIDGE_EXIT_DEADLINE)?.ok_or_else(|| {
        io::Error::other(format!(
            "the bridge was still serving {BRIDGE_EXIT_DEADLINE:?} after it started"
        ))
    })
}

#[test]
fn spec_3_3_the_bridge_refuses_an_existing_runtime_directory_that_grants_access_to_group_and_other_runtime_directory_is_private_or_refused()
 {
    let fixture = Fixture::new().unwrap();
    let runtime = runtime_directory_of(&fixture).unwrap();
    fs::create_dir_all(&runtime).unwrap();
    fs::set_permissions(
        &runtime,
        fs::Permissions::from_mode(GROUP_OTHER_READABLE_DIRECTORY_MODE),
    )
    .unwrap();

    let output = output_of_a_bridge_that_must_end_by_itself(&fixture).unwrap();

    assert_eq!(
        output.status.code(),
        Some(REFUSED_RUNTIME_DIRECTORY_EXIT_CODE)
    );
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        format!(
            "{runtime} already exists and is mode 0755, which grants access to group or other; it must be a directory of yours with no access for group or other: run `chmod 700 '{runtime}'`\n",
            runtime = runtime.display()
        )
    );
    assert_eq!(
        mode_of(&runtime).unwrap(),
        GROUP_OTHER_READABLE_DIRECTORY_MODE
    );
}

#[test]
fn spec_3_3_the_bridge_refuses_a_symbolic_link_in_place_of_the_runtime_directory_runtime_directory_is_private_or_refused()
 {
    let fixture = Fixture::new().unwrap();
    let runtime = runtime_directory_of(&fixture).unwrap();
    let target = fixture.root.join("elsewhere");
    fs::create_dir_all(&target).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(PRIVATE_DIRECTORY_MODE)).unwrap();
    std::os::unix::fs::symlink(&target, &runtime).unwrap();

    let output = output_of_a_bridge_that_must_end_by_itself(&fixture).unwrap();

    assert_eq!(
        output.status.code(),
        Some(REFUSED_RUNTIME_DIRECTORY_EXIT_CODE)
    );
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        format!(
            "{} already exists and is a symbolic link; it must be a directory of yours with no access for group or other\n",
            runtime.display()
        )
    );
}

const READ_SEARCH_ONLY_DIRECTORY_MODE: u32 = 0o500;
const DROPPED_FRAME_COUNT_NOT_WRITTEN: &str = "cannot write the dropped-frame count: ";
const EXIT_CHECK_FAILED_CODE: i32 = 3;
/// The operating system's number for a process that has no descriptor left to open one more file.
const TOO_MANY_OPEN_FILES_ERROR_NUMBER: i32 = 24;
/// The descriptor limit that leaves the three standard streams open and one descriptor free, where a pipe needs two.
const NO_ROOM_FOR_A_PIPE: &str = "4";
/// Closes the descriptors a test runner may leave open, such as the heavy gate's lock, which a process under so low a limit aborts on.
const CLOSE_INHERITED_DESCRIPTORS: &str = "exec 3>&- 4>&- 5>&- 6>&- 7>&- 8>&- 9>&-";

/// Starts a bridge serving a live harness with the given temporary directory, waits for it to say that it cannot write its dropped-frame count, ends the harness, and says that line and the status the bridge then exits with.
fn dropped_frame_line_and_the_exit_of_the_bridge_once_its_harness_ends(
    fixture: &Fixture,
    temporary_directory: &Path,
) -> io::Result<(String, ExitStatus)> {
    let harness = live_harness(fixture)?;
    let mut bridge = fixture.started_bridge(
        fixture
            .bridge()
            .env("TMPDIR", temporary_directory)
            .args(["run", &harness.id().to_string(), "--no-debug"])
            .stdout(Stdio::null())
            .stderr(Stdio::piped()),
    )?;
    let standard_error = bridge
        .standard_error
        .take()
        .ok_or_else(|| io::Error::other("the bridge has no standard error"))?;
    let lines = lines_forwarded(standard_error);
    let line = first_line_starting_with(&lines, DROPPED_FRAME_COUNT_NOT_WRITTEN)?;
    drop(harness);
    let status = exit_status_of_a_bridge_that_must_end_by_itself(bridge)?;
    Ok((line, status))
}

#[cfg(target_os = "macos")]
#[test]
fn claude_code_plugin_8_the_bridge_ends_with_its_session_where_ps_cannot_be_found() {
    let fixture = Fixture::new().unwrap();
    let no_programs = directory_without_programs(&fixture).unwrap();
    let messaging_socket = UnixListener::bind(&fixture.messaging_socket).unwrap();
    let harness = live_harness(&fixture).unwrap();
    let mut bridge = fixture
        .started_bridge(
            fixture
                .bridge()
                .env("PATH", &no_programs)
                .args(["run", &harness.id().to_string(), "--no-debug"])
                .stdout(Stdio::null())
                .stderr(Stdio::piped()),
        )
        .unwrap();
    let lines = lines_forwarded(bridge.standard_error.take().unwrap());
    let cause = first_line_starting_with(&lines, "cannot run ps").unwrap();

    drop(messaging_socket);
    fs::remove_file(&fixture.messaging_socket).unwrap();
    let status = exit_status_of_a_bridge_that_must_end_by_itself(bridge).unwrap();

    assert_eq!(
        cause,
        format!(
            "cannot run ps: {}",
            io::Error::from_raw_os_error(NO_SUCH_FILE_ERROR_NUMBER)
        )
    );
    assert_eq!(status.code(), Some(0));
}

/// A stand-in for `ps` that lists every process and fails without a word where one is asked for.
#[cfg(target_os = "macos")]
const LISTS_ALL_AND_TELLS_OF_NONE_ALONE: &str =
    "#!/bin/sh\ncase \"$*\" in *-A*) exec /bin/ps \"$@\" ;; esac\nexit 1\n";

#[cfg(target_os = "macos")]
#[test]
fn a_ps_that_fails_without_a_word_is_told_and_not_taken_for_the_end_of_the_session() {
    let fixture = Fixture::new().unwrap();
    let stand_ins = directory_without_programs(&fixture).unwrap();
    let ps = stand_ins.join(PROCESS_LISTER);
    fs::write(&ps, LISTS_ALL_AND_TELLS_OF_NONE_ALONE).unwrap();
    fs::set_permissions(&ps, fs::Permissions::from_mode(EXECUTABLE_FILE_MODE)).unwrap();
    let _messaging_socket = UnixListener::bind(&fixture.messaging_socket).unwrap();
    let harness = live_harness(&fixture).unwrap();
    let mut bridge = fixture
        .started_bridge(
            fixture
                .bridge()
                .env("PATH", &stand_ins)
                .args(["run", &harness.id().to_string(), "--no-debug"])
                .stdout(Stdio::null())
                .stderr(Stdio::piped()),
        )
        .unwrap();
    let lines = lines_forwarded(bridge.standard_error.take().unwrap());

    let told = first_line_starting_with(&lines, "ps failed");
    bridge.end().unwrap();

    assert_eq!(told.unwrap(), "ps failed: exit status: 1");
}

#[test]
fn a_server_of_the_session_with_another_runtime_directory_than_the_bridge_is_told_of() {
    let fixture = Fixture::new().unwrap();
    fixture
        .type_to_the_keeper(&["network", "create", NETWORK])
        .unwrap();
    fixture.type_to_the_keeper(&["create", CARD]).unwrap();
    let _messaging_socket = UnixListener::bind(&fixture.messaging_socket).unwrap();
    let _member = fixture.spawn_claimed_member(CARD).unwrap();
    let [server] = socket_files_in(&runtime_directory_of(&fixture).unwrap()).unwrap()[..] else {
        panic!("the session's server alone has a socket by now");
    };
    let elsewhere = fixture.root.join("elsewhere");
    let _turn = BRIDGE_TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let mut bridge = fixture
        .started_bridge(
            fixture
                .bridge()
                .env("XDG_RUNTIME_DIR", &elsewhere)
                .args(["run", &std::process::id().to_string(), "--no-debug"])
                .stdout(Stdio::null())
                .stderr(Stdio::piped()),
        )
        .unwrap();
    let lines = lines_forwarded(bridge.standard_error.take().unwrap());

    let socket = elsewhere
        .join(runtime_directory_of(&fixture).unwrap().file_name().unwrap())
        .join(format!("{}.sock", server.pid));
    let told = first_line_starting_with(&lines, &socket.display().to_string());
    bridge.end().unwrap();

    assert!(
        told.unwrap()
            .contains("cannot connect to the inbox socket: ")
    );
}

fn lines_forwarded(source: impl io::Read + Send + 'static) -> mpsc::Receiver<String> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        for line in io::BufReader::new(source).lines().map_while(Result::ok) {
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    receiver
}

/// The first forwarded line that starts with the prefix, within the deadline, failing with the line it waited for.
fn first_line_starting_with(lines: &mpsc::Receiver<String>, prefix: &str) -> io::Result<String> {
    let started_waiting = Instant::now();
    loop {
        match lines
            .recv_timeout(DROPPED_FRAME_LINE_DEADLINE.saturating_sub(started_waiting.elapsed()))
        {
            Ok(line) if line.starts_with(prefix) => return Ok(line),
            Ok(_) => {}
            Err(RecvTimeoutError::Timeout) => {
                return Err(io::Error::other(format!(
                    "the bridge wrote no line starting '{prefix}' within {DROPPED_FRAME_LINE_DEADLINE:?}"
                )));
            }
            Err(RecvTimeoutError::Disconnected) => {
                return Err(io::Error::other(format!(
                    "the bridge ended before it wrote a line starting '{prefix}'"
                )));
            }
        }
    }
}

#[test]
fn spec_3_12_the_bridge_serves_though_the_temporary_directory_is_missing_runtime_directory_is_private_or_refused()
 {
    let fixture = Fixture::new().unwrap();

    let (line, status) = dropped_frame_line_and_the_exit_of_the_bridge_once_its_harness_ends(
        &fixture,
        &fixture.root.join("no-such-temporary-directory"),
    )
    .unwrap();

    assert_eq!(
        line,
        "cannot write the dropped-frame count: No such file or directory (os error 2)"
    );
    assert_eq!(status.code(), Some(0));
}

#[test]
fn spec_3_12_the_bridge_serves_though_the_temporary_directory_is_not_writable_runtime_directory_is_private_or_refused()
 {
    let fixture = Fixture::new().unwrap();
    let temporary_directory = fixture.root.join("read-only-temporary-directory");
    fs::create_dir(&temporary_directory).unwrap();
    fs::set_permissions(
        &temporary_directory,
        fs::Permissions::from_mode(READ_SEARCH_ONLY_DIRECTORY_MODE),
    )
    .unwrap();

    let (line, status) = dropped_frame_line_and_the_exit_of_the_bridge_once_its_harness_ends(
        &fixture,
        &temporary_directory,
    )
    .unwrap();

    assert_eq!(
        line,
        "cannot write the dropped-frame count: Permission denied (os error 13)"
    );
    assert_eq!(status.code(), Some(0));
}

#[test]
fn spec_3_12_the_doctor_reports_its_report_though_the_temporary_directory_is_unusable_runtime_directory_is_private_or_refused()
 {
    let fixture = Fixture::new().unwrap();
    let unusable = [
        fixture.root.join("no-such-temporary-directory"),
        fixture.root.join("read-only-temporary-directory"),
    ];
    fs::create_dir(&unusable[1]).unwrap();
    fs::set_permissions(
        &unusable[1],
        fs::Permissions::from_mode(READ_SEARCH_ONLY_DIRECTORY_MODE),
    )
    .unwrap();

    for temporary_directory in &unusable {
        let doctor = fixture
            .bridge()
            .env("TMPDIR", temporary_directory)
            .arg("doctor")
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();

        let report = String::from_utf8(doctor.stdout).unwrap();
        assert_eq!(
            doctor.status.code(),
            Some(EXIT_CHECK_FAILED_CODE),
            "{} {report}",
            temporary_directory.display()
        );
        assert!(report.ends_with("dropped frames: unknown\n"), "{report}");
        assert_eq!(String::from_utf8(doctor.stderr).unwrap(), "");
    }
}

#[test]
fn spec_3_3_the_bridge_refuses_to_start_when_it_cannot_make_a_pipe_to_learn_its_user_runtime_directory_is_private_or_refused()
 {
    let fixture = Fixture::new().unwrap();
    let configured = fixture.bridge();
    let mut limited = Command::new("sh");
    limited
        .args([
            "-c",
            &format!(
                "{CLOSE_INHERITED_DESCRIPTORS}; ulimit -n {NO_ROOM_FOR_A_PIPE}; exec \"$0\" \"$@\""
            ),
            common::BRIDGE,
            "run",
            &exited_harness_pid().unwrap(),
        ])
        .env_clear()
        .envs(
            configured
                .get_envs()
                .filter_map(|(name, value)| value.map(|value| (name, value))),
        )
        .current_dir(&fixture.root);

    let output = limited.output_within(COMMAND_ENDS_WITHIN).unwrap();

    assert_eq!(
        output.status.code(),
        Some(REFUSED_RUNTIME_DIRECTORY_EXIT_CODE)
    );
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        format!(
            "cannot learn the user this process runs as: it could not make a pipe: {}\n",
            std::io::Error::from_raw_os_error(TOO_MANY_OPEN_FILES_ERROR_NUMBER)
        )
    );
}

const PRODUCT_DIRECTORY: &str = "estafette";
const STRIPS_OWNER_WRITE_AND_ALL_OTHER_ACCESS_UMASK: &str = "0277";
const STRIPS_OWNER_READ_AND_ALL_OTHER_ACCESS_UMASK: &str = "0477";
const STRIPS_OWNER_SEARCH_AND_ALL_OTHER_ACCESS_UMASK: &str = "0177";
const STRIPS_OWNER_READ_AND_SEARCH_AND_ALL_OTHER_ACCESS_UMASK: &str = "0577";
const STRIPS_EVERY_ACCESS_UMASK: &str = "0777";
const LOOSE_DIRECTORY_REFUSAL: &str = "mode 0755, which grants access to group or other";
const SYMBOLIC_LINK_REFUSAL: &str = "a symbolic link";
const REFUSAL_CONSEQUENCE: &str =
    "it must be a directory of yours with no access for group or other";

fn config_directory_of(fixture: &Fixture) -> PathBuf {
    fixture
        .root
        .join(common::CONFIG_HOME)
        .join(PRODUCT_DIRECTORY)
}

fn traces_directory_with_private_parents(fixture: &Fixture) -> io::Result<PathBuf> {
    let traces = fixture.traces_directory()?;
    let data_base = traces
        .parent()
        .ok_or_else(|| io::Error::other("the trace directory has no parent"))?;
    fs::create_dir_all(data_base)?;
    fs::set_permissions(
        data_base,
        fs::Permissions::from_mode(PRIVATE_DIRECTORY_MODE),
    )?;
    Ok(traces)
}

fn loose_directory_at(directory: &Path) -> io::Result<()> {
    fs::create_dir_all(directory)?;
    fs::set_permissions(
        directory,
        fs::Permissions::from_mode(GROUP_OTHER_READABLE_DIRECTORY_MODE),
    )
}

fn symbolic_link_at(directory: &Path, fixture: &Fixture) -> io::Result<PathBuf> {
    let target = fixture.root.join("elsewhere");
    fs::create_dir_all(&target)?;
    fs::set_permissions(&target, fs::Permissions::from_mode(PRIVATE_DIRECTORY_MODE))?;
    std::os::unix::fs::symlink(&target, directory)?;
    Ok(target)
}

#[test]
fn observability_decision_4_the_bridge_refuses_an_existing_trace_directory_that_grants_access_to_group_and_other_bridge_directories_are_private_or_refused()
 {
    let fixture = Fixture::new().unwrap();
    let traces = traces_directory_with_private_parents(&fixture).unwrap();
    loose_directory_at(&traces).unwrap();

    let output = run_bridge(&fixture, &["run", &exited_harness_pid().unwrap()]).unwrap();

    assert_eq!(
        output.status.code(),
        Some(REFUSED_RUNTIME_DIRECTORY_EXIT_CODE)
    );
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        format!(
            "cannot create the trace directory {path}: {path} already exists and is {LOOSE_DIRECTORY_REFUSAL}; {REFUSAL_CONSEQUENCE}: run `chmod 700 '{path}'`\n",
            path = traces.display()
        )
    );
    assert_eq!(
        mode_of(&traces).unwrap(),
        GROUP_OTHER_READABLE_DIRECTORY_MODE
    );
}

#[test]
fn observability_decision_4_the_bridge_refuses_a_symbolic_link_in_place_of_the_trace_directory_bridge_directories_are_private_or_refused()
 {
    let fixture = Fixture::new().unwrap();
    let traces = traces_directory_with_private_parents(&fixture).unwrap();
    let target = symbolic_link_at(&traces, &fixture).unwrap();

    let output = run_bridge(&fixture, &["run", &exited_harness_pid().unwrap()]).unwrap();

    assert_eq!(
        output.status.code(),
        Some(REFUSED_RUNTIME_DIRECTORY_EXIT_CODE)
    );
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        format!(
            "cannot create the trace directory {path}: {path} already exists and is {SYMBOLIC_LINK_REFUSAL}; {REFUSAL_CONSEQUENCE}; run with --no-debug to write no trace\n",
            path = traces.display()
        )
    );
    assert_eq!(mode_of(&target).unwrap(), PRIVATE_DIRECTORY_MODE);
    assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
}

struct StartUnderUmask {
    exit_code: Option<i32>,
    errors: String,
    created_modes: Vec<(PathBuf, u32)>,
}

fn bridge_under_umask(fixture: &Fixture, umask: &str) -> io::Result<Command> {
    let configured = fixture.bridge();
    let mut under_umask = Command::new("sh");
    under_umask
        .args([
            "-c",
            &format!("umask {umask}; exec \"$0\" \"$@\""),
            common::BRIDGE,
            "run",
            &exited_harness_pid()?,
        ])
        .env_clear()
        .envs(
            configured
                .get_envs()
                .filter_map(|(name, value)| value.map(|value| (name, value))),
        )
        .current_dir(&fixture.root);
    Ok(under_umask)
}

fn start_bridge_under_umask(umask: &str) -> io::Result<StartUnderUmask> {
    let fixture = Fixture::new()?;
    let traces = fixture.traces_directory()?;
    let data_base = traces
        .parent()
        .ok_or_else(|| io::Error::other("the trace directory has no parent"))?
        .to_path_buf();
    fs::create_dir_all(fixture.data_home())?;
    let output = bridge_under_umask(&fixture, umask)?.output_within(COMMAND_ENDS_WITHIN)?;

    let created_modes = [data_base, traces]
        .into_iter()
        .map(|created| mode_of(&created).map(|mode| (created, mode)))
        .collect::<io::Result<Vec<_>>>()?;
    Ok(StartUnderUmask {
        exit_code: output.status.code(),
        errors: String::from_utf8_lossy(&output.stderr).into_owned(),
        created_modes,
    })
}

fn assert_started_with_private_directories(start: &StartUnderUmask, umask: &str) {
    assert_eq!(start.exit_code, Some(0), "umask {umask}: {}", start.errors);
    for (created, mode) in &start.created_modes {
        assert_eq!(
            *mode,
            PRIVATE_DIRECTORY_MODE,
            "umask {umask}: {}",
            created.display()
        );
    }
}

#[test]
fn spec_3_3_the_bridge_creates_its_directories_private_under_a_umask_that_strips_the_owners_write_bit_bridge_directories_are_private_or_refused()
 {
    let start = start_bridge_under_umask(STRIPS_OWNER_WRITE_AND_ALL_OTHER_ACCESS_UMASK).unwrap();

    assert_started_with_private_directories(&start, STRIPS_OWNER_WRITE_AND_ALL_OTHER_ACCESS_UMASK);
}

#[test]
fn spec_3_3_the_bridge_creates_its_directories_private_under_a_umask_that_strips_the_owners_read_bit_bridge_directories_are_private_or_refused()
 {
    let start = start_bridge_under_umask(STRIPS_OWNER_READ_AND_ALL_OTHER_ACCESS_UMASK).unwrap();

    assert_started_with_private_directories(&start, STRIPS_OWNER_READ_AND_ALL_OTHER_ACCESS_UMASK);
}

#[test]
fn spec_3_3_the_bridge_creates_its_directories_private_under_a_umask_that_strips_the_owners_search_bit_bridge_directories_are_private_or_refused()
 {
    let start = start_bridge_under_umask(STRIPS_OWNER_SEARCH_AND_ALL_OTHER_ACCESS_UMASK).unwrap();

    assert_started_with_private_directories(&start, STRIPS_OWNER_SEARCH_AND_ALL_OTHER_ACCESS_UMASK);
}

#[test]
fn spec_3_3_the_bridge_creates_its_directories_private_under_a_umask_that_strips_the_owners_read_and_search_bits_bridge_directories_are_private_or_refused()
 {
    let start =
        start_bridge_under_umask(STRIPS_OWNER_READ_AND_SEARCH_AND_ALL_OTHER_ACCESS_UMASK).unwrap();

    assert_started_with_private_directories(
        &start,
        STRIPS_OWNER_READ_AND_SEARCH_AND_ALL_OTHER_ACCESS_UMASK,
    );
}

#[test]
fn spec_3_3_the_bridge_creates_its_directories_private_under_a_umask_that_strips_every_access_bridge_directories_are_private_or_refused()
 {
    let start = start_bridge_under_umask(STRIPS_EVERY_ACCESS_UMASK).unwrap();

    assert_started_with_private_directories(&start, STRIPS_EVERY_ACCESS_UMASK);
}

#[test]
fn session_from_what_it_is_handed_decision_3_the_bridge_goes_on_where_its_umask_closes_the_ancestors_it_makes()
 {
    let fixture = Fixture::new().unwrap();

    let output = bridge_under_umask(&fixture, STRIPS_OWNER_SEARCH_AND_ALL_OTHER_ACCESS_UMASK)
        .unwrap()
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();

    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let told = String::from_utf8(output.stderr).unwrap();
    let traces_directory = fixture.traces_directory().unwrap();
    assert_eq!(
        told,
        format!(
            "{NO_TRACE_WRITTEN}cannot create the trace directory {}: Permission denied (os error 13); once that is put right, the next start writes one\n",
            traces_directory.parent().unwrap().display()
        )
    );
}

const SYSTEM_TEMPORARY_DIRECTORY: &str = "/tmp";
const CONFIG_BASE_UNDER_HOME: &str = ".config";

#[test]
fn the_program_keeps_no_identity_file_2_the_bridge_makes_no_configuration_directory() {
    let fixture = Fixture::new().unwrap();
    let harness_pid = exited_harness_pid().unwrap();

    for (arguments, status) in [
        (&["run", &harness_pid][..], 0),
        (&["doctor"], EXIT_CHECK_FAILED_CODE),
    ] {
        for is_named in [true, false] {
            let mut bridge = fixture.bridge();
            if !is_named {
                bridge.env_remove("XDG_CONFIG_HOME");
            }
            let ended = bridge
                .args(arguments)
                .output_within(COMMAND_ENDS_WITHIN)
                .unwrap();
            assert_eq!(ended.status.code(), Some(status), "{ended:?}");
        }
    }

    for base in [
        fixture.root.join(common::CONFIG_HOME),
        fixture
            .root
            .join(common::HOME_DIRECTORY)
            .join(CONFIG_BASE_UNDER_HOME),
    ] {
        assert!(!base.exists(), "{}", base.display());
    }
}

#[test]
fn spec_3_3_the_bridge_keeps_its_state_files_in_the_system_temporary_directory_when_none_is_set() {
    let fixture = Fixture::new().unwrap();
    let harness_pid = exited_harness_pid().unwrap();
    let count_file = dropped_frames_path(
        Path::new(SYSTEM_TEMPORARY_DIRECTORY),
        Pid(harness_pid.parse().unwrap()),
    );

    let output = fixture
        .bridge()
        .env_remove("TMPDIR")
        .env_remove("XDG_RUNTIME_DIR")
        .args(["run", &harness_pid, "--no-debug"])
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();

    let errors = String::from_utf8(output.stderr).unwrap();
    let count = fs::read_to_string(&count_file);
    drop(fs::remove_file(&count_file));
    assert_eq!(output.status.code(), Some(0), "{errors}");
    assert_eq!(count.unwrap(), "0 0 0", "{errors}");
}

const PLUGIN_DIRECTORY: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/plugin");
const SHIPPED_PLUGIN: &str = include_str!("../plugin/.claude-plugin/plugin.json");
const SHIPPED_PLUGIN_HOOKS: &str = include_str!("../plugin/hooks/hooks.json");
const SESSION_START: &str = "SessionStart";
const NEW_SESSION: &str = "startup";
const MESSAGING_SOCKET: &str = "CLAUDE_CODE_MESSAGING_SOCKET";
const MESSAGING_TOKEN: &str = "CLAUDE_CODE_MESSAGING_TOKEN";
/// Keeps what a command of the plugin writes open to the bridge it starts, so a read of it ends once that bridge has ended too.
const OUTPUT_OPEN_TO_THE_BRIDGE: &str = "exec 3>&1";
const INSTALLED_PROGRAMS_UNDER_HOME: &str = ".local/bin";
const ESTAFETTE_PROGRAM: &str = "estafette";
const BRIDGE_PROGRAM: &str = "estafette-bridge-claude";
const EXECUTABLE_FILE_MODE: u32 = 0o700;
const BRIDGE_ARGUMENTS_FILE: &str = "bridge-arguments";
const BRIDGE_ARGUMENTS_DEADLINE: Duration = Duration::from_secs(30);
/// Answers as the released `estafette` 0.1.0 does, whose help shows the network's name as required and whose server refuses to start without it.
const ESTAFETTE_0_1_0: &str = r#"#!/bin/sh
case "$*" in
"mcp --help" | "help mcp") cat <<'HELP'
Serve the six MCP tools of one network on standard input and output, reading its configuration and cards; refuses a network whose configuration is missing or invalid

Usage: estafette mcp [OPTIONS] <NETWORK>

Arguments:
  <NETWORK>


Options:
      --cards-dir <CARDS_DIR>
          The cards directory, replacing the default one

      --debug
          Write the debug trace of this run, the default until v1.0.0.

          Writes two files per run, readable by you alone, in traces/ under the data directory ($XDG_DATA_HOME/estafette, or ~/.local/share/estafette): <start>-<run>-estafette.events.jsonl, the run's typed events, which is the file safe to post; and <start>-<run>-estafette.raw.jsonl, iroh's own lines with real addresses and full ids, which is not safe to post. The first line on standard error names both files.

          Bounds: each file rolls over once at 64 MiB into a .1 file that replaces any earlier one, so a run keeps at most 128 MiB per file; at each start the oldest runs are removed, both files together, until the directory holds at most 1 GiB, keeping every run whose events file was written in the last 10 minutes.

      --no-debug
          Write no debug trace for this run: create no trace file and start no trace writer

  -h, --help
          Print help (see a summary with '-h')
HELP
;;
*) printf 'error: the following required arguments were not provided:\n  <NETWORK>\n' >&2; exit 2 ;;
esac
"#;
/// Answers `help mcp` as the released `estafette` 0.2.2 does, whose server runs without `--name` and whose help names no such option.
const ESTAFETTE_0_2_2: &str = r#"#!/bin/sh
[ "$*" = "help mcp" ] || printf '%s\n' "$*" >>"$HOME/estafette-arguments"
[ "$*" != "help mcp" ] || cat <<'HELP'
Serve one network to an agent over MCP, on standard input and output

Usage: estafette mcp [OPTIONS] [NETWORK]

Arguments:
  [NETWORK]
          The network to serve, which must exist. Without a name: `local`, else the only network here, else a new network `local`. With several and none named `local`, name one. Where ESTAFETTE_INVITATION holds an invitation: the network it invites to and no other, joined here first

Options:
      --cards-dir <CARDS_DIR>
          The cards directory, replacing the default one

      --udp-port <PORT>
          The UDP port this member's endpoint binds, 1 to 65535, on IPv4 and, where this machine has it, on IPv6, kept for the life of the process; init fails while another process holds it; any free port when left out; refused in a network that names no host

      --announce <IP:PORT>
          An address other members can reach this member at, announced as given, before every address its endpoint finds by itself; up to 8, one a flag, each an IP address and a port such as 203.0.113.7:4242, the IPv6 ones in square brackets; refused: a host name, an unspecified or link-local IPv6 address, port 0, and any address in a network that names no host; nothing checks that it is reachable

      --debug
          Write the debug trace of this run, the default until v1.0.0.

          Writes two files per run, readable by you alone, in traces/ under the data directory ($XDG_DATA_HOME/estafette, or ~/.local/share/estafette): <start>-<run>-estafette.events.jsonl, the run's typed events, which is the file safe to post; and <start>-<run>-estafette.raw.jsonl, iroh's own lines with real addresses and full ids, which is not safe to post. The first line on standard error names both files.

          Bounds: each file rolls over once at 64 MiB into a .1 file that replaces any earlier one, so a run keeps at most 128 MiB per file; at each start the oldest runs are removed, both files together, until the directory holds at most 1 GiB, keeping every run whose events file was written in the last 10 minutes.

      --no-debug
          Write no debug trace for this run: create no trace file and start no trace writer

  -h, --help
          Print help (see a summary with '-h')
HELP
"#;
/// Answers `help mcp` as the released `estafette` 0.4.0 does in what the plugin asks of it: it takes a name and a card, and knows no handed key.
const ESTAFETTE_0_4_0: &str = r#"#!/bin/sh
[ "$*" = "help mcp" ] || printf '%s\n' "$*" >>"$HOME/estafette-arguments"
[ "$*" != "help mcp" ] || printf '      --name <NAME>\n          Join under this name at the start, before `join` is called; its card must be here already\n      --card <PATH>\n'
"#;
/// Answers `help mcp` as the released `estafette` 0.5.0 does in what the plugin asks of it: it takes a name, a card and a handed key, and no keeper.
const ESTAFETTE_0_5_0: &str = r#"#!/bin/sh
[ "$*" = "help mcp" ] || printf '%s\n' "$*" >>"$HOME/estafette-arguments"
[ "$*" != "help mcp" ] || printf '      --name <NAME>\n          Join under this name at the start, before `join` is called; its card must be here already, unless `ESTAFETTE_KEY` hands the key\n      --card <PATH>\n'
"#;
const A_PROGRAM_THAT_IGNORES_THE_KEY_IS_TOLD_OF: &str = "estafette is installed but older than handed keys and ignores `ESTAFETTE_KEY`, so do not call `join`; the line that installs it is `curl -fsSL https://raw.githubusercontent.com/the-agents-of-anarchy/estafette/main/install.sh | sh`, to be run only on the user's word, and this session must be restarted afterwards. If the new session has no estafette tools, ask the user to type `/mcp reconnect plugin:estafette:estafette`, since Claude Code leaves a server alone for 15 minutes after it failed.\n";
/// Fails at every command, so its help names nothing.
const ESTAFETTE_THAT_FAILS: &str = "#!/bin/sh\nexit 1\n";
const AN_OLDER_PROGRAM_IS_TOLD_OF: &str = "estafette is installed but older than this plugin, which is made for a newer one; the line that installs it is `curl -fsSL https://raw.githubusercontent.com/the-agents-of-anarchy/estafette/main/install.sh | sh`, to be run only on the user's word, and this session must be restarted afterwards. If the new session has no estafette tools, ask the user to type `/mcp reconnect plugin:estafette:estafette`, since Claude Code leaves a server alone for 15 minutes after it failed.\n";
/// Fails, saying so, since the program alone asks a keeper and no stand-in for the program does.
const KEEPER_THAT_TELLS_IT_WAS_ASKED: &str =
    "#!/bin/sh\necho 'the plugin asked the keeper itself' >&2\nexit 1\n";
/// A stand-in for the bridge that says of a server what stands in a file of the home directory named for its process id, and does what is given where it is started for anything else.
macro_rules! bridge_that {
    ($does:literal) => {
        concat!(
            "#!/bin/sh\n[ \"$1\" != whose ] || exec /bin/cat \"$HOME/said-by-$2\"\n",
            $does
        )
    };
}
/// What the name of the file begins with from which a stand-in for the bridge reads what a server says.
const SAID_BY: &str = "said-by-";
/// Writes the arguments it was started with into the home directory, whole at once.
const BRIDGE_THAT_TELLS_ITS_ARGUMENTS: &str = bridge_that!(
    "printf '%s' \"$*\" >\"$HOME/arguments-being-written\" && mv \"$HOME/arguments-being-written\" \"$HOME/bridge-arguments\"\n"
);

fn install_program(fixture: &Fixture, name: &str, script: &str) -> io::Result<()> {
    install_program_in(&installed_programs_of(fixture)?, name, script)
}

fn install_program_in(directory: &Path, name: &str, script: &str) -> io::Result<()> {
    let program = directory.join(name);
    fs::write(&program, script)?;
    fs::set_permissions(&program, fs::Permissions::from_mode(EXECUTABLE_FILE_MODE))
}

/// Installs the program that was built beside this test.
fn install_built_program(fixture: &Fixture, name: &str) -> io::Result<()> {
    let program = installed_programs_of(fixture)?.join(name);
    if program.exists() {
        fs::remove_file(&program)?;
    }
    std::os::unix::fs::symlink(Path::new(BRIDGE).with_file_name(name), program)
}

/// Installs the built program and the built keeper that its server asks.
fn install_built_programs_of_a_server(fixture: &Fixture) -> io::Result<()> {
    [ESTAFETTE_PROGRAM, KEEPER_PROGRAM]
        .into_iter()
        .try_for_each(|name| install_built_program(fixture, name))
}

fn installed_programs_of(fixture: &Fixture) -> io::Result<PathBuf> {
    let directory = fixture
        .root
        .join(common::HOME_DIRECTORY)
        .join(INSTALLED_PROGRAMS_UNDER_HOME);
    fs::create_dir_all(&directory)?;
    Ok(directory)
}

/// A command line of the plugin as Claude Code runs it from this process in a session with a messaging socket and its token, with the programs the fixture's home holds.
fn plugin_command(fixture: &Fixture, line: &str) -> Command {
    let mut command = Command::new(SHELL);
    command
        .args(["-c", &format!("{OUTPUT_OPEN_TO_THE_BRIDGE}\n{line}")])
        .env_clear()
        .env("CLAUDE_PLUGIN_ROOT", PLUGIN_DIRECTORY)
        .env("HOME", fixture.root.join(common::HOME_DIRECTORY))
        .env("PATH", SYSTEM_PROGRAMS_PATH)
        .env(MESSAGING_SOCKET, &fixture.messaging_socket)
        .env(MESSAGING_TOKEN, &fixture.messaging_token)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

/// One command line of the shipped hooks file, the seconds after which Claude Code ends it, with every process it started, where the plugin says so, and whether Claude Code goes on beside it.
struct ShippedHook {
    line: String,
    seconds_waited_for: Option<u64>,
    is_async: bool,
}

/// The command lines of a shipped file of hooks whose matcher takes what the event tells.
fn shipped_hooks(file: &str, event: &str, told: &str) -> io::Result<Vec<ShippedHook>> {
    let hooks: serde_json::Value = serde_json::from_str(file)?;
    hooks
        .pointer(&format!("/hooks/{event}"))
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter(|group| {
            group
                .get("matcher")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|matcher| matcher.split('|').any(|taken| taken == told))
        })
        .filter_map(|group| group.get("hooks").and_then(serde_json::Value::as_array))
        .flatten()
        .map(|hook| {
            let line = hook
                .get("command")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| io::Error::other(format!("a hook with no command: {hook}")))?;
            Ok(ShippedHook {
                line: line.to_owned(),
                seconds_waited_for: hook.get("timeout").and_then(serde_json::Value::as_u64),
                is_async: hook.get("async") == Some(&Value::Bool(true)),
            })
        })
        .collect()
}

/// One command the plugin has Claude Code run on an event, and the seconds after which Claude Code ends it where the plugin says so.
struct PluginHook {
    command: Command,
    seconds_waited_for: Option<u64>,
}

/// The commands of the shipped hooks file whose matcher takes what the event tells, each as Claude Code runs it from this process, with the programs the fixture's home holds.
fn plugin_hooks(fixture: &Fixture, event: &str, told: &str) -> io::Result<Vec<PluginHook>> {
    Ok(shipped_hooks(SHIPPED_PLUGIN_HOOKS, event, told)?
        .into_iter()
        .map(|hook| PluginHook {
            command: plugin_command(fixture, &hook.line),
            seconds_waited_for: hook.seconds_waited_for,
        })
        .collect())
}

/// What the plugin's session-start hooks together give Claude to read.
fn told_by_the_plugin_at_session_start(fixture: &Fixture) -> io::Result<String> {
    told_by(plugin_hooks(fixture, SESSION_START, NEW_SESSION)?)
}

/// What the plugin's session-start hooks together give Claude to read where a variable of the session, started so, is absent, or holds the text given.
fn told_by_the_plugin_without(
    variable: &str,
    fixture: &Fixture,
    held: Option<&str>,
    start: &str,
) -> io::Result<String> {
    let mut hooks = plugin_hooks(fixture, SESSION_START, start)?;
    for hook in &mut hooks {
        hook.command
            .env_remove(variable)
            .envs(held.map(|text| (variable, text)));
    }
    told_by(hooks)
}

/// What the hooks together write, failing when one ends badly or complains on standard error.
fn told_by(hooks: Vec<PluginHook>) -> io::Result<String> {
    let mut told = String::new();
    for mut hook in hooks {
        let ended = hook.command.ended_within(COMMAND_ENDS_WITHIN)?;
        if !ended.status.success() || !ended.stderr.is_empty() {
            return Err(io::Error::other(format!("a hook failed: {ended:?}")));
        }
        told.push_str(&String::from_utf8_lossy(&ended.stdout));
    }
    Ok(told)
}

fn arguments_of_a_bridge_for_this_process() -> String {
    format!("run {}", std::process::id())
}

/// The arguments the plugin started the bridge with, waited for until the bridge has told them.
fn arguments_of_the_started_bridge(fixture: &Fixture) -> Result<String, String> {
    let home = fixture.root.join(common::HOME_DIRECTORY);
    let mut watch = GrowthWatch::of_path(&home)?;
    first_found_as_files_grow(
        &mut watch,
        BRIDGE_ARGUMENTS_DEADLINE,
        Instant::now,
        || {},
        |_watch| fs::read_to_string(home.join(BRIDGE_ARGUMENTS_FILE)).ok(),
    )
    .map_err(|ending| match ending {
        WaitEnded::RanOut => {
            format!("the plugin started no bridge within {BRIDGE_ARGUMENTS_DEADLINE:?}")
        }
        WaitEnded::Watcher(ending) => ending.to_string(),
    })
}

#[test]
fn claude_code_plugin_5_a_program_of_0_1_is_told_of_with_the_line_that_installs_a_newer_one_and_the_bridge_still_starts()
 {
    let fixture = Fixture::new().unwrap();
    install_program(&fixture, ESTAFETTE_PROGRAM, ESTAFETTE_0_1_0).unwrap();
    install_program(&fixture, BRIDGE_PROGRAM, BRIDGE_THAT_TELLS_ITS_ARGUMENTS).unwrap();

    assert_eq!(
        told_by_the_plugin_at_session_start(&fixture).unwrap(),
        AN_OLDER_PROGRAM_IS_TOLD_OF
    );
    assert_eq!(
        arguments_of_the_started_bridge(&fixture).unwrap(),
        arguments_of_a_bridge_for_this_process()
    );
}

#[test]
fn claude_code_plugin_5_a_program_without_the_name_option_is_told_of_as_older_and_the_bridge_still_starts()
 {
    let fixture = Fixture::new().unwrap();
    install_program(&fixture, ESTAFETTE_PROGRAM, ESTAFETTE_0_2_2).unwrap();
    install_program(&fixture, BRIDGE_PROGRAM, BRIDGE_THAT_TELLS_ITS_ARGUMENTS).unwrap();

    assert_eq!(
        told_by_the_plugin_at_session_start(&fixture).unwrap(),
        AN_OLDER_PROGRAM_IS_TOLD_OF
    );
    assert_eq!(
        arguments_of_the_started_bridge(&fixture).unwrap(),
        arguments_of_a_bridge_for_this_process()
    );
}

#[test]
fn claude_code_plugin_5_a_program_that_fails_at_help_is_told_of_as_older() {
    let fixture = Fixture::new().unwrap();
    install_program(&fixture, ESTAFETTE_PROGRAM, ESTAFETTE_THAT_FAILS).unwrap();
    install_program(&fixture, BRIDGE_PROGRAM, BRIDGE_THAT_TELLS_ITS_ARGUMENTS).unwrap();

    assert_eq!(
        told_by_the_plugin_at_session_start(&fixture).unwrap(),
        AN_OLDER_PROGRAM_IS_TOLD_OF
    );
}

#[test]
fn claude_code_plugin_5_the_program_built_beside_this_plugin_starts_the_bridge_with_nothing_told() {
    let fixture = Fixture::new().unwrap();
    install_built_programs_of_a_server(&fixture).unwrap();
    install_program(&fixture, BRIDGE_PROGRAM, BRIDGE_THAT_TELLS_ITS_ARGUMENTS).unwrap();

    assert_eq!(told_by_the_plugin_at_session_start(&fixture).unwrap(), "");
    assert_eq!(
        arguments_of_the_started_bridge(&fixture).unwrap(),
        arguments_of_a_bridge_for_this_process()
    );
}

/// Each text that says to restart says the way back where the plugin starts no server, and only there.
#[test]
fn one_plugin_a_harness_21_a_text_that_says_to_restart_says_the_way_back_where_no_server_starts() {
    for (missing, told) in [
        (ESTAFETTE_PROGRAM, A_MISSING_SERVER_PROGRAM_IS_TOLD_OF),
        (BRIDGE_PROGRAM, A_MISSING_BRIDGE_IS_TOLD_OF),
    ] {
        let machine = PluginMachine::new().unwrap();
        machine.has_no(missing).unwrap();

        assert_eq!(
            machine.told_at_the_start_of(SESSION, NEW_SESSION).unwrap(),
            told
        );
        assert_eq!(
            machine.why_no_server_starts_for(SESSION).unwrap().is_some(),
            told.contains(THE_WAY_BACK),
            "{missing}"
        );
    }
}

/// Every way Claude Code says a session started, and how many bridges the plugin starts for it.
const BRIDGES_OF_EACH_START: [(&str, usize); 5] = [
    (NEW_SESSION, 1),
    ("resume", 1),
    ("fork", 1),
    ("clear", 0),
    ("compact", 0),
];

#[test]
fn one_plugin_a_harness_18_a_new_a_resumed_and_a_forked_session_each_get_one_bridge_and_no_other_start_does()
 {
    let fixture = Fixture::new().unwrap();
    install_program(
        &fixture,
        ESTAFETTE_PROGRAM,
        ESTAFETTE_THAT_TELLS_ITS_ARGUMENTS,
    )
    .unwrap();
    install_program(&fixture, KEEPER_PROGRAM, KEEPER_THAT_TELLS_IT_WAS_ASKED).unwrap();
    install_program(
        &fixture,
        BRIDGE_PROGRAM,
        BRIDGE_THAT_WRITES_AMONG_THE_HOOKS_WORDS,
    )
    .unwrap();

    for (start, bridges) in BRIDGES_OF_EACH_START {
        assert_eq!(
            told_by(plugin_hooks(&fixture, SESSION_START, start).unwrap()).unwrap(),
            format!(
                "bridge started: {}\n",
                arguments_of_a_bridge_for_this_process()
            )
            .repeat(bridges),
            "{start}"
        );
    }
}

#[test]
fn one_plugin_a_harness_18_the_hook_a_person_writes_into_the_settings_runs_at_the_starts_the_plugins_bridge_does()
 {
    let starts = |hooks: &str| {
        serde_json::from_str::<Value>(hooks)
            .unwrap()
            .pointer("/hooks/SessionStart/0/matcher")
            .cloned()
            .unwrap()
    };

    assert_eq!(
        starts(include_str!("../hooks/session-start.json")),
        starts(SHIPPED_PLUGIN_HOOKS)
    );
}

/// Runs each hook it reads as Claude Code does, one line saying whether to go on beside it and the next holding its command, with the input it was given last, says in its turn each line it is told to, and ends once no more can come.
const STAND_IN_FOR_CLAUDE_CODE: &str = r#"
while read -r way && IFS= read -r line; do
  case $way in
  given) input=$line ;;
  async)
    sh -c "$line" <<INPUT &
$input
INPUT
    ;;
  waited-for)
    sh -c "$line" <<INPUT
$input
INPUT
    ;;
  say) printf '%s\n' "$line" ;;
  esac
done
"#;
const WHAT_THE_MODEL_READS: &str = "what-the-model-reads";
const STANDARD_ERROR_OF_THE_SESSION: &str = "standard-error-of-the-session";
const THE_FIRST_PROMPT: &str = "the first prompt";

/// A session of a stand-in for Claude Code that has the hooks of one shipped file, with the programs built beside this test.
struct StandInSession {
    hooks_file: String,
    pid: Pid,
    process: StartedProgram,
    fixture: Fixture,
    _messaging_socket: UnixListener,
}

impl StandInSession {
    fn with_the_hooks_of(hooks_file: &str) -> io::Result<Self> {
        let fixture = Fixture::new()?;
        let programs = installed_programs_of(&fixture)?;
        for name in [ESTAFETTE_PROGRAM, BRIDGE_PROGRAM, KEEPER_PROGRAM] {
            install_built_program(&fixture, name)?;
        }
        let messaging_socket = UnixListener::bind(&fixture.messaging_socket)?;
        let process = StartedProgram::spawned(
            plugin_command(&fixture, STAND_IN_FOR_CLAUDE_CODE)
                .envs(fixture.own_directories())
                .env("TMPDIR", fixture.temporary_directory())
                .env(
                    "PATH",
                    format!("{}:{SYSTEM_PROGRAMS_PATH}", programs.display()),
                )
                .stdin(Stdio::piped())
                .stdout(fs::File::create(fixture.root.join(WHAT_THE_MODEL_READS))?)
                .stderr(fs::File::create(
                    fixture.root.join(STANDARD_ERROR_OF_THE_SESSION),
                )?),
            "the stand-in session",
            &fixture.root.programs,
        )?;
        Ok(Self {
            hooks_file: hooks_file.to_owned(),
            pid: Pid(process.id()),
            process,
            fixture,
            _messaging_socket: messaging_socket,
        })
    }

    /// Has the stand-in run its hooks of a session start of the kind.
    fn starts_by(&mut self, start: &str) -> io::Result<()> {
        self.runs_its_hooks_of(start, &format!(r#"{{"source":"{start}"}}"#), |hook| {
            if hook.is_async { "async" } else { "waited-for" }
        })
    }

    /// Has the stand-in run its hooks of a start of the kind for a subagent of the session, waiting for each, since one that starts no bridge ends.
    fn has_a_subagent_start_by(&mut self, start: &str) -> io::Result<()> {
        self.runs_its_hooks_of(
            start,
            &format!(r#"{{{FIELDS_OF_A_SUBAGENT},"source":"{start}"}}"#),
            |_hook| "waited-for",
        )
    }

    fn runs_its_hooks_of(
        &mut self,
        start: &str,
        input: &str,
        way_to_run: impl Fn(&ShippedHook) -> &'static str,
    ) -> io::Result<()> {
        writeln!(self.process, "given\n{input}")?;
        for hook in shipped_hooks(&self.hooks_file, SESSION_START, start)? {
            writeln!(self.process, "{}\n{}", way_to_run(&hook), hook.line)?;
        }
        Ok(())
    }

    /// What the doctor, run in the session, says of the check.
    fn told_by_the_doctor_of(&mut self, check: &str) -> Result<String, String> {
        writeln!(self.process, "waited-for\n{BRIDGE_PROGRAM} doctor")
            .map_err(|gone| gone.to_string())?;
        let read = self.read_by_the_model_up_to_the_first_prompt()?;
        read.lines()
            .find(|line| line.contains(check))
            .map(str::to_owned)
            .ok_or(read)
    }

    /// What the model has read once the hooks let the session go on to its first prompt.
    fn read_by_the_model_up_to_the_first_prompt(&mut self) -> Result<String, String> {
        let read_file = self.fixture.root.join(WHAT_THE_MODEL_READS);
        let mut watch = GrowthWatch::of_path(&read_file)?;
        writeln!(self.process, "say\n{THE_FIRST_PROMPT}").map_err(|gone| gone.to_string())?;
        first_found_as_files_grow(
            &mut watch,
            COMMAND_ENDS_WITHIN,
            Instant::now,
            || {},
            |_watch| {
                fs::read_to_string(&read_file)
                    .ok()
                    .filter(|read| read.contains(THE_FIRST_PROMPT))
            },
        )
        .map_err(|ending| match ending {
            WaitEnded::RanOut => {
                format!("the session reached no prompt within {COMMAND_ENDS_WITHIN:?} of its start")
            }
            WaitEnded::Watcher(ending) => ending.to_string(),
        })
    }

    fn bridges(&self) -> Result<BTreeSet<Pid>, ProcessTableError> {
        Ok(other_bridges_of(
            self.pid,
            self.pid,
            &SystemProcessTable.list()?,
        ))
    }

    /// The parents, nearest first, of each bridge that serves the session.
    fn parents_of_its_bridges(&self) -> Result<Vec<Vec<Pid>>, ProcessTableError> {
        let entries = SystemProcessTable.list()?;
        Ok(other_bridges_of(self.pid, self.pid, &entries)
            .into_iter()
            .map(|bridge| line_of_parents(&entries, bridge))
            .collect())
    }

    /// Waits until as many later bridges as given have said that the session is served already.
    fn wait_until_bridges_have_yielded(&self, yielded: usize) -> Result<(), String> {
        let traces = self
            .fixture
            .traces_directory()
            .map_err(|failure| failure.to_string())?;
        let mut watch = GrowthWatch::of_path(&traces)?;
        first_found_as_files_grow(
            &mut watch,
            BRIDGE_START_DEADLINE,
            Instant::now,
            || {},
            |watch| {
                watch_each_file_in(&traces, watch).ok()?;
                let lines = bridge_events_lines(&traces).ok()?;
                let already_served = lines
                    .iter()
                    .filter(|line| line.event == ALREADY_SERVED_EVENT);
                (already_served.count() == yielded).then_some(())
            },
        )
        .map_err(|ending| match ending {
            WaitEnded::RanOut => {
                format!("{yielded} later bridges did not yield within {BRIDGE_START_DEADLINE:?}")
            }
            WaitEnded::Watcher(ending) => ending.to_string(),
        })
    }

    /// Asks the process table until the bridges given alone serve the session, within the time in which a bridge must end.
    fn wait_until_its_bridges_are(&self, awaited: &BTreeSet<Pid>) -> Result<(), String> {
        let began = Instant::now();
        loop {
            let bridges = self.bridges().map_err(|fault| fault.to_string())?;
            if bridges == *awaited {
                return Ok(());
            }
            if began.elapsed() > BRIDGE_EXIT_DEADLINE {
                return Err(format!(
                    "the bridges {bridges:?} and not {awaited:?} ran {BRIDGE_EXIT_DEADLINE:?} later"
                ));
            }
        }
    }

    /// Ends the stand-in as a session ends, once every hook it waits for has, with nothing told to its bridge, and waits until the bridges beneath it have ended.
    fn ends(&mut self) -> io::Result<ExitStatus> {
        close_standard_input(&mut self.process);
        self.process.exit_within(COMMAND_ENDS_WITHIN)?.ok_or_else(|| {
            io::Error::other(format!(
                "a hook that the session waits for had not ended within {COMMAND_ENDS_WITHIN:?} of the session's end"
            ))
        })
    }
}

impl Drop for StandInSession {
    fn drop(&mut self) {
        let ended = self.process.end().map_err(|failure| failure.to_string());
        let bridges_ended = self.wait_until_its_bridges_are(&BTreeSet::new());
        let failures: Vec<String> = [ended, bridges_ended]
            .into_iter()
            .filter_map(Result::err)
            .collect();
        if !failures.is_empty() {
            fail_unless_already_failing(&failures.join("; "));
        }
    }
}

/// The pids of the processes above the process in the table, nearest first.
fn line_of_parents(entries: &[ProcessEntry], pid: Pid) -> Vec<Pid> {
    std::iter::successors(Some(pid), |child| {
        entries
            .iter()
            .find(|entry| entry.pid == *child)
            .map(|entry| entry.parent_pid)
    })
    .skip(1)
    .take(entries.len())
    .collect()
}

/// Claude Code takes for its own child's what comes from a process beneath it, so the bridge that a shipped hook starts must stand there.
#[test]
fn the_bridge_that_a_shipped_hook_starts_is_a_child_of_its_claude_code() {
    for shipped_file in [SHIPPED_PLUGIN_HOOKS, SHIPPED_HOOK_BY_HAND] {
        let mut session = StandInSession::with_the_hooks_of(shipped_file).unwrap();

        session.starts_by(NEW_SESSION).unwrap();
        wait_until_the_bridge_serves(&session.fixture, session.pid).unwrap();

        let parents = session.parents_of_its_bridges().unwrap();
        assert_eq!(parents.len(), 1, "{parents:?}");
        assert!(
            parents.iter().all(|parents| parents.contains(&session.pid)),
            "a bridge has the parents {parents:?} and not Claude Code, {}, started by {shipped_file}",
            session.pid
        );
    }
}

/// The hook that 0.4.0 has a person write, after which the bridge is nobody's child.
const HOOK_BY_HAND_OF_0_4_0: &str = r#"{"hooks": {"SessionStart": [{"matcher": "startup|resume|fork", "hooks": [{"type": "command", "command": "nohup estafette-bridge-claude run \"$PPID\" >/dev/null 2>&1 </dev/null &"}]}]}}"#;

#[test]
fn the_doctor_passes_a_bridge_beneath_its_claude_code_and_fails_any_other_with_what_follows_and_what_to_do()
 {
    for (hooks, told) in [
        (
            SHIPPED_PLUGIN_HOOKS,
            "ok    bridge is a child of Claude Code",
        ),
        (
            SHIPPED_HOOK_BY_HAND,
            "ok    bridge is a child of Claude Code",
        ),
        (
            HOOK_BY_HAND_OF_0_4_0,
            "FAIL  bridge is a child of Claude Code: it is not, so on Linux a session that skips permission prompts holds its messages for approval and drops them after five minutes without it, though their senders read `delivered`; update the plugin with `claude plugin marketplace update estafette` and `claude plugin update estafette@estafette`, or, if you wrote the hook yourself, write it as https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#connect-claude-code-by-hand has it, and open a new session",
        ),
    ] {
        let mut session = StandInSession::with_the_hooks_of(hooks).unwrap();
        session.starts_by(NEW_SESSION).unwrap();
        wait_until_the_bridge_serves(&session.fixture, session.pid).unwrap();

        assert_eq!(
            session
                .told_by_the_doctor_of("child of Claude Code")
                .unwrap(),
            told
        );
    }
}

#[test]
fn a_session_goes_on_beside_its_bridge_which_writes_nothing_into_it() {
    let hooks_of_the_guide = settings_that_hook_the_bridge(GUIDE).unwrap();
    assert_eq!(hooks_of_the_guide.len(), 1, "{hooks_of_the_guide:?}");
    for hooks_file in hooks_of_the_guide
        .iter()
        .map(Value::to_string)
        .chain([SHIPPED_PLUGIN_HOOKS, SHIPPED_HOOK_BY_HAND].map(str::to_owned))
    {
        let mut session = StandInSession::with_the_hooks_of(&hooks_file).unwrap();
        session.starts_by(NEW_SESSION).unwrap();
        wait_until_the_bridge_serves(&session.fixture, session.pid).unwrap();

        let read = session.read_by_the_model_up_to_the_first_prompt().unwrap();

        assert_eq!(read, format!("{THE_FIRST_PROMPT}\n"), "{hooks_file}");
        assert_eq!(
            fs::read_to_string(session.fixture.root.join(STANDARD_ERROR_OF_THE_SESSION)).unwrap(),
            "",
            "{hooks_file}"
        );
        assert_eq!(session.parents_of_its_bridges().unwrap().len(), 1);
    }
}

#[test]
fn every_later_start_in_a_session_leaves_the_bridge_of_its_first() {
    for shipped_file in [SHIPPED_PLUGIN_HOOKS, SHIPPED_HOOK_BY_HAND] {
        let mut session = StandInSession::with_the_hooks_of(shipped_file).unwrap();
        session.starts_by(NEW_SESSION).unwrap();
        wait_until_the_bridge_serves(&session.fixture, session.pid).unwrap();
        let first = session.bridges().unwrap();
        assert_eq!(first.len(), 1, "{first:?}");

        let mut later_bridges = 0;
        for (start, bridges) in BRIDGES_OF_EACH_START {
            session.starts_by(start).unwrap();
            later_bridges += bridges;
        }
        session
            .wait_until_bridges_have_yielded(later_bridges)
            .unwrap();

        session.wait_until_its_bridges_are(&first).unwrap();
    }
}

#[test]
fn a_subagents_starts_add_no_bridge_to_that_of_its_session_and_end_none() {
    let mut session = StandInSession::with_the_hooks_of(SHIPPED_PLUGIN_HOOKS).unwrap();
    session.starts_by(NEW_SESSION).unwrap();
    wait_until_the_bridge_serves(&session.fixture, session.pid).unwrap();
    let bridge_of_the_session = session.bridges().unwrap();

    for start in [NEW_SESSION, "resume", "compact"] {
        session.has_a_subagent_start_by(start).unwrap();
    }
    let read = session.read_by_the_model_up_to_the_first_prompt().unwrap();

    assert_eq!(read, format!("{THE_FIRST_PROMPT}\n"));
    assert_eq!(session.bridges().unwrap(), bridge_of_the_session);
    let bridges_ever_started = bridge_events_lines(&session.fixture.traces_directory().unwrap())
        .unwrap()
        .iter()
        .filter(|line| line.event == BRIDGE_STARTED_EVENT)
        .count();
    assert_eq!(bridges_ever_started, 1);
}

#[test]
fn a_bridge_ends_within_ten_seconds_of_its_session() {
    for shipped_file in [SHIPPED_PLUGIN_HOOKS, SHIPPED_HOOK_BY_HAND] {
        let mut session = StandInSession::with_the_hooks_of(shipped_file).unwrap();
        session.starts_by(NEW_SESSION).unwrap();
        wait_until_the_bridge_serves(&session.fixture, session.pid).unwrap();
        session.starts_by("resume").unwrap();
        session.wait_until_bridges_have_yielded(1).unwrap();

        let told_to_end = Instant::now();
        session.ends().unwrap();

        assert_eq!(session.bridges().unwrap(), BTreeSet::new());
        let took = told_to_end.elapsed();
        assert!(took < BRIDGE_EXIT_DEADLINE, "{took:?}");
    }
}

#[test]
fn harness_a_stand_in_session_is_over_only_once_a_hook_that_it_does_not_wait_for_has_ended() {
    let mut session = StandInSession::with_the_hooks_of(SHIPPED_PLUGIN_HOOKS).unwrap();
    writeln!(session.process, "async\nexec {RUNS_UNTIL_KILLED}").unwrap();

    assert_over_after_what_it_started(session.pid.0, || drop(session));
}

const ESTAFETTE_ARGUMENTS_FILE: &str = "estafette-arguments";
/// Names `--keeper`, `--name` and `--card` when asked for `help mcp`, knows no `show-network-mark`, as 0.7.1 does not, and writes the arguments of each other start as a line of a file in the home directory.
const ESTAFETTE_THAT_TELLS_ITS_ARGUMENTS: &str = r#"#!/bin/sh
[ "$*" != show-network-mark ] || exit 2
printf '%s\n' "$*" >>"$HOME/estafette-arguments"
[ "$*" != "help mcp" ] || printf '      --keeper <PATH>\n      --name <NAME>\n          unless `ESTAFETTE_KEY` hands the key\n      --card <PATH>\n'
"#;

#[test]
fn claude_code_plugin_5_no_hook_starts_a_process_the_bridge_would_take_for_a_server() {
    let fixture = Fixture::new().unwrap();
    install_program(
        &fixture,
        ESTAFETTE_PROGRAM,
        ESTAFETTE_THAT_TELLS_ITS_ARGUMENTS,
    )
    .unwrap();
    install_program(&fixture, KEEPER_PROGRAM, KEEPER_THAT_TELLS_IT_WAS_ASKED).unwrap();
    install_program(&fixture, BRIDGE_PROGRAM, BRIDGE_THAT_TELLS_ITS_ARGUMENTS).unwrap();

    assert_eq!(told_by_the_plugin_at_session_start(&fixture).unwrap(), "");

    let home = fixture.root.join(common::HOME_DIRECTORY);
    assert_eq!(
        fs::read_to_string(home.join(ESTAFETTE_ARGUMENTS_FILE)).unwrap(),
        "help mcp\n"
    );
}

#[test]
fn claude_code_plugin_5_where_no_program_is_installed_both_are_told_of_as_missing_and_none_as_older()
 {
    let fixture = Fixture::new().unwrap();

    assert_eq!(
        told_by_the_plugin_at_session_start(&fixture).unwrap(),
        BOTH_MISSING_PROGRAMS_ARE_TOLD_OF
    );
}

#[test]
fn claude_code_plugin_5_a_server_that_could_not_start_for_want_of_its_program_is_told_how_its_tools_come_back_and_no_bridge_starts()
 {
    let fixture = Fixture::new().unwrap();
    install_program(
        &fixture,
        BRIDGE_PROGRAM,
        BRIDGE_THAT_WRITES_AMONG_THE_HOOKS_WORDS,
    )
    .unwrap();

    assert_eq!(
        told_by_the_plugin_at_session_start(&fixture).unwrap(),
        A_MISSING_SERVER_PROGRAM_IS_TOLD_OF
    );
}

#[test]
fn claude_code_plugin_5_a_missing_program_is_told_of_by_name_with_the_line_that_installs_it() {
    let fixture = Fixture::new().unwrap();
    install_program(&fixture, ESTAFETTE_PROGRAM, ESTAFETTE_0_1_0).unwrap();

    assert_eq!(
        told_by_the_plugin_at_session_start(&fixture).unwrap(),
        format!(
            "{} {THE_WAY_BACK}\n",
            A_MISSING_BRIDGE_IS_TOLD_OF.trim_end()
        )
    );
}

const BOTH_MISSING_PROGRAMS_ARE_TOLD_OF: &str = "estafette is not installed (missing: estafette estafette-bridge-claude); the line that installs it is `curl -fsSL https://raw.githubusercontent.com/the-agents-of-anarchy/estafette/main/install.sh | sh`, to be run only on the user's word, and this session must be restarted afterwards. If the new session has no estafette tools, ask the user to type `/mcp reconnect plugin:estafette:estafette`, since Claude Code leaves a server alone for 15 minutes after it failed.\n";
const A_MISSING_SERVER_PROGRAM_IS_TOLD_OF: &str = "estafette is not installed (missing: estafette); the line that installs it is `curl -fsSL https://raw.githubusercontent.com/the-agents-of-anarchy/estafette/main/install.sh | sh`, to be run only on the user's word, and this session must be restarted afterwards. If the new session has no estafette tools, ask the user to type `/mcp reconnect plugin:estafette:estafette`, since Claude Code leaves a server alone for 15 minutes after it failed.\n";
const THE_WAY_BACK: &str = "If the new session has no estafette tools, ask the user to type `/mcp reconnect plugin:estafette:estafette`, since Claude Code leaves a server alone for 15 minutes after it failed.";
const A_MISSING_BRIDGE_IS_TOLD_OF: &str = "estafette is not installed (missing: estafette-bridge-claude); the line that installs it is `curl -fsSL https://raw.githubusercontent.com/the-agents-of-anarchy/estafette/main/install.sh | sh`, to be run only on the user's word, and this session must be restarted afterwards.\n";

/// Writes the arguments it was started with among the words of the hook that started it.
const BRIDGE_THAT_WRITES_AMONG_THE_HOOKS_WORDS: &str =
    bridge_that!("echo \"bridge started: $*\" >&3\n");

#[test]
fn one_plugin_a_harness_16_a_session_without_a_messaging_socket_or_its_token_is_told_once_why_no_message_appears_and_gets_no_bridge()
 {
    let fixture = Fixture::new().unwrap();
    install_program(
        &fixture,
        ESTAFETTE_PROGRAM,
        ESTAFETTE_THAT_TELLS_ITS_ARGUMENTS,
    )
    .unwrap();
    install_program(&fixture, KEEPER_PROGRAM, KEEPER_THAT_TELLS_IT_WAS_ASKED).unwrap();
    install_program(
        &fixture,
        BRIDGE_PROGRAM,
        BRIDGE_THAT_WRITES_AMONG_THE_HOOKS_WORDS,
    )
    .unwrap();

    assert_eq!(
        told_by_the_plugin_at_session_start(&fixture).unwrap(),
        format!(
            "bridge started: {}\n",
            arguments_of_a_bridge_for_this_process()
        ),
        "with a messaging socket and its token"
    );
    for variable in [MESSAGING_SOCKET, MESSAGING_TOKEN] {
        for held in [None, Some("")] {
            for start in ["startup", "resume", "fork"] {
                assert_eq!(
                    told_by_the_plugin_without(variable, &fixture, held, start).unwrap(),
                    one_line(&[TOLD_WHY_NONE_APPEARS]),
                    "{variable} {held:?} {start}"
                );
            }
        }
    }
}

#[test]
fn one_plugin_a_harness_16_a_session_without_a_messaging_socket_is_told_of_a_missing_program_alone()
{
    let fixture = Fixture::new().unwrap();
    install_program(&fixture, ESTAFETTE_PROGRAM, ESTAFETTE_0_1_0).unwrap();

    assert_eq!(
        told_by_the_plugin_without(MESSAGING_SOCKET, &fixture, None, NEW_SESSION).unwrap(),
        format!(
            "{} {THE_WAY_BACK}\n",
            A_MISSING_BRIDGE_IS_TOLD_OF.trim_end()
        )
    );
}

const INSIDE_CLAUDE_CODE: &str = "CLAUDECODE";

/// What the built doctor says of a messaging socket that is not named, where the variable that Claude Code sets in what it starts is absent, or holds the text given.
fn told_by_the_doctor_of_the_unnamed_socket(
    fixture: &Fixture,
    inside: Option<&str>,
) -> io::Result<String> {
    let report = fixture
        .bridge()
        .env_remove(MESSAGING_SOCKET)
        .envs(inside.map(|text| (INSIDE_CLAUDE_CODE, text)))
        .arg("doctor")
        .output_within(COMMAND_ENDS_WITHIN)?;
    String::from_utf8_lossy(&report.stdout)
        .lines()
        .find(|line| line.contains(MESSAGING_SOCKET))
        .map(str::to_owned)
        .ok_or_else(|| io::Error::other(format!("no socket line in: {report:?}")))
}

#[test]
fn one_plugin_a_harness_16_the_doctor_knows_by_claude_codes_variable_whether_it_runs_inside_a_session()
 {
    let fixture = Fixture::new().unwrap();

    assert_eq!(
        told_by_the_doctor_of_the_unnamed_socket(&fixture, Some("1")).unwrap(),
        "FAIL  socket path exists: CLAUDE_CODE_MESSAGING_SOCKET is not set: this session has no messaging socket"
    );
    for outside in [None, Some("")] {
        assert_eq!(
            told_by_the_doctor_of_the_unnamed_socket(&fixture, outside).unwrap(),
            "FAIL  socket path exists: CLAUDE_CODE_MESSAGING_SOCKET is not set; run the doctor inside the session",
            "{outside:?}"
        );
    }
}

#[test]
fn one_plugin_a_harness_16_a_session_without_a_messaging_socket_still_gets_its_server() {
    let fixture = Fixture::new().unwrap();
    install_program(
        &fixture,
        ESTAFETTE_PROGRAM,
        ESTAFETTE_THAT_TELLS_ITS_ARGUMENTS,
    )
    .unwrap();
    install_program(&fixture, KEEPER_PROGRAM, KEEPER_THAT_TELLS_IT_WAS_ASKED).unwrap();

    let ended = plugin_server(&fixture)
        .unwrap()
        .env_remove(MESSAGING_SOCKET)
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();

    assert!(ended.status.success(), "{ended:?}");
    let home = fixture.root.join(common::HOME_DIRECTORY);
    let keeper = installed_programs_of(&fixture)
        .unwrap()
        .join(KEEPER_PROGRAM);
    assert_eq!(
        fs::read_to_string(home.join(ESTAFETTE_ARGUMENTS_FILE))
            .unwrap()
            .lines()
            .filter(|run| *run != "help mcp")
            .collect::<Vec<_>>(),
        [format!("mcp --keeper {}", keeper.display())]
    );
}

/// The plugin's server as Claude Code starts it from this process, with the programs the fixture's home holds.
fn plugin_server(fixture: &Fixture) -> io::Result<Command> {
    let plugin: Value = serde_json::from_str(SHIPPED_PLUGIN)?;
    let word = |pointer: &str| {
        plugin
            .pointer(&format!("/mcpServers/estafette/{pointer}"))
            .and_then(Value::as_str)
            .map(|word| format!("\"{word}\""))
            .ok_or_else(|| io::Error::other(format!("the plugin's server has no {pointer}")))
    };
    let words = [word("command")?, word("args/0")?, word("args/1")?];
    Ok(plugin_command(
        fixture,
        &format!("exec {}", words.join(" ")),
    ))
}

const SESSION_ID: &str = "CLAUDE_CODE_SESSION_ID";
const PLUGIN_DATA: &str = "CLAUDE_PLUGIN_DATA";
const TOOL_SUCCEEDED: &str = "PostToolUse";
const JOIN_TOOL: &str = "mcp__plugin_estafette_estafette__join";
const HOOK_INPUT_FILE: &str = "hook-input";

/// Which Claude Code runs the hooks.
#[derive(Clone, Copy, Debug)]
enum ClaudeCode {
    ThisProcess,
    AnotherProcess,
    /// One of this process's id on another machine that shares the plugin's data directory.
    OnAnotherMachine,
    /// One of the process id given, which stands in the place of the process that runs the hook.
    OfProcess(u32),
    /// One of this process's id that started at another moment of the machine's present start: a container beside or after another, or an id used again.
    StartedApartWithTheSameId,
}

impl ClaudeCode {
    const fn boot_mark(self) -> &'static str {
        match self {
            Self::ThisProcess
            | Self::AnotherProcess
            | Self::OfProcess(_)
            | Self::StartedApartWithTheSameId => "6f1c0a52-1d3b-4f7e-9c04-2b8a5d9e7f10",
            Self::OnAnotherMachine => "b7a94e31-58c2-4a6d-8f15-0c3e9d2b6a47",
        }
    }

    const fn process_start(self) -> &'static str {
        match self {
            Self::ThisProcess
            | Self::AnotherProcess
            | Self::OfProcess(_)
            | Self::OnAnotherMachine => "4811",
            Self::StartedApartWithTheSameId => "90277",
        }
    }

    const BOOT_MARK: &str = "BOOT_MARK";
    const TELL_THE_BOOT_MARK: &str =
        "#!/bin/sh\n[ \"$*\" = '-n kern.bootsessionuuid' ] && printf '%s\\n' \"$BOOT_MARK\"\n";
    const PROCESS_START: &str = "PROCESS_START";
    /// Answers for the status file of a process as a Linux does where the machine is one, with a name that holds brackets, and reads every other file.
    const TELL_THE_START_IN_A_STATUS_FILE: &str = r#"#!/bin/sh
case "$1" in
/proc/*/stat)
  [ "$STARTS_STAND_IN_A_STATUS_FILE" = yes ] || exit 1
  printf '1 (claude (a) code) S 0 1 1 0 -1 4194560 1 0 0 0 0 0 0 0 20 0 1 0 %s 0 0\n' "$PROCESS_START"
  ;;
*) exec /bin/cat "$@" ;;
esac
"#;
    /// Tells when a process started as `ps` does, in words around the moment that the machine has for it.
    const TELL_THE_START_TO_PS: &str = "#!/bin/sh\n[ \"$1 $2 $3\" = '-o lstart= -p' ] && printf 'Mon Dec 29 %s 2026\\n' \"$PROCESS_START\"\n";

    /// The process id by which the plugin tells this Claude Code from others.
    fn process_id(self) -> u32 {
        match self {
            Self::OfProcess(process_id) => process_id,
            Self::ThisProcess
            | Self::AnotherProcess
            | Self::OnAnotherMachine
            | Self::StartedApartWithTheSameId => std::process::id(),
        }
    }

    /// The word of a hook's command with this Claude Code's process id where the shell would have put the one that runs it.
    fn told_its_process_id(self, word: &OsStr) -> OsString {
        match self {
            Self::OfProcess(process_id) => word
                .to_string_lossy()
                .replace("$PPID", &process_id.to_string())
                .into(),
            Self::ThisProcess
            | Self::AnotherProcess
            | Self::OnAnotherMachine
            | Self::StartedApartWithTheSameId => word.to_owned(),
        }
    }

    /// The command as this Claude Code runs it.
    fn running(self, command: &Command) -> Command {
        let mut run = Command::new(SHELL);
        match self {
            Self::ThisProcess
            | Self::OfProcess(_)
            | Self::OnAnotherMachine
            | Self::StartedApartWithTheSameId => run.args(["-c", r#"exec "$@""#]),
            Self::AnotherProcess => run.args(["-c", r#""$@"; exit $?"#]),
        };
        run.arg(SHELL)
            .arg(command.get_program())
            .args(
                command
                    .get_args()
                    .map(|word| self.told_its_process_id(word)),
            )
            .env_clear()
            .envs(
                command
                    .get_envs()
                    .filter_map(|(name, held)| Some((name, held?))),
            )
            .env(Self::BOOT_MARK, self.boot_mark())
            .env(Self::PROCESS_START, self.process_start())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        run
    }
}

/// The fields of its own that a hook's input has where the tool `join` answered, both given as JSON texts.
fn fields_of_an_answered_join(asked: &str, answer: &str) -> String {
    format!(
        r#""tool_name":"{JOIN_TOOL}","tool_input":{asked},"tool_response":[{{"type":"text","text":{}}}],"tool_use_id":"toolu_1","duration_ms":5075,"mcp_server":{{"name":"plugin:estafette:estafette","source":"plugin"}}"#,
        json!(answer)
    )
}

/// Where a machine tells when a process of it started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StartsToldBy {
    AStatusFile,
    Ps,
}

const STARTS_STAND_IN_A_STATUS_FILE: &str = "STARTS_STAND_IN_A_STATUS_FILE";

/// What the bridge says of a server that has joined under the name and whose messages are taken up.
fn said_by_a_member(name: &str) -> String {
    format!("joined {name}\nattached yes\n")
}

/// What the bridge says of a server that has joined under the name and whose messages nobody takes up.
fn said_by_a_member_nobody_takes_messages_up_for(name: &str) -> String {
    format!("joined {name}\nattached no\n")
}

/// What the bridge says of a server that has joined under the name in the network and whose messages are taken up.
fn said_by_a_member_of(network: &str, name: &str) -> String {
    format!("joined {name}\nnetwork {network}\nattached yes\n")
}

/// What the bridge says of a server whose join at its start still asks for the name.
fn said_by_a_server_that_asks_for(name: &str) -> String {
    format!("joining {name}\nattached yes\n")
}

/// What the bridge says of a server that something keeps out of its network, in the server's sentence.
fn said_by_a_refused_server(sentence: &str) -> String {
    format!("kept-out {sentence}\nattached yes\n")
}

/// What the bridge says of a server that waits for its agent to call `join`.
const SAID_BY_A_WAITING_SERVER: &str =
    "waiting Join first, with the name you were given.\nattached yes\n";

/// A machine whose Claude Code has the plugin, with an `estafette` that tells its arguments.
struct PluginMachine {
    fixture: Fixture,
    claude_code: ClaudeCode,
    starts_told_by: StartsToldBy,
    /// What `CLAUDE_PLUGIN_DATA` holds, where Claude Code sets it.
    data_directory_told: Option<PathBuf>,
    has_a_messaging_socket: bool,
    /// What the person's environment holds beside what the plugin is given, or in place of it.
    persons_variables: Vec<(&'static str, OsString)>,
}

/// Installs an `estafette` and a bridge that tell their arguments, with a keeper that nobody but the program may ask.
fn install_programs_of_this_plugin(fixture: &Fixture) -> io::Result<()> {
    install_program(
        fixture,
        ESTAFETTE_PROGRAM,
        ESTAFETTE_THAT_TELLS_ITS_ARGUMENTS,
    )?;
    install_program(fixture, BRIDGE_PROGRAM, BRIDGE_THAT_TELLS_ITS_ARGUMENTS)?;
    install_program(fixture, KEEPER_PROGRAM, KEEPER_THAT_TELLS_IT_WAS_ASKED)
}

impl PluginMachine {
    fn new() -> io::Result<Self> {
        let fixture = Fixture::new()?;
        install_programs_of_this_plugin(&fixture)?;
        install_program(&fixture, BOOT_MARK_PROGRAM, ClaudeCode::TELL_THE_BOOT_MARK)?;
        install_program(&fixture, "cat", ClaudeCode::TELL_THE_START_IN_A_STATUS_FILE)?;
        install_program(
            &fixture,
            PROCESS_LIST_PROGRAM,
            ClaudeCode::TELL_THE_START_TO_PS,
        )?;
        fs::create_dir(Self::working_directory_under(&fixture.root))?;
        Ok(Self {
            data_directory_told: Some(Self::plugin_data_under(&fixture.root)),
            fixture,
            claude_code: ClaudeCode::ThisProcess,
            starts_told_by: StartsToldBy::AStatusFile,
            has_a_messaging_socket: true,
            persons_variables: Vec::new(),
        })
    }

    /// The directory in which the hooks and the server of a machine under the root are run.
    fn working_directory_under(root: &Path) -> PathBuf {
        root.join("session-directory")
    }

    /// What stands in the directory the hooks and the server are run in.
    fn files_in_the_working_directory(&self) -> io::Result<Vec<OsString>> {
        fs::read_dir(Self::working_directory_under(&self.fixture.root))?
            .map(|entry| Ok(entry?.file_name()))
            .collect()
    }

    /// The data directory of the plugin on a machine whose files stand under the root.
    fn plugin_data_under(root: &Path) -> PathBuf {
        root.join("plugin-data")
    }

    fn plugin_data(&self) -> PathBuf {
        Self::plugin_data_under(&self.fixture.root)
    }

    /// The variables by which Claude Code tells what it starts for the session of that session and of the plugin's data directory.
    fn variables_of(&self, session: &str) -> Vec<(&'static str, OsString)> {
        let in_a_status_file = match self.starts_told_by {
            StartsToldBy::AStatusFile => "yes",
            StartsToldBy::Ps => "no",
        };
        std::iter::once((SESSION_ID, session.into()))
            .chain([(STARTS_STAND_IN_A_STATUS_FILE, in_a_status_file.into())])
            .chain(
                self.data_directory_told
                    .iter()
                    .map(|told| (PLUGIN_DATA, told.into())),
            )
            .chain(self.persons_variables.iter().cloned())
            .collect()
    }

    /// Claude Code's transcript of the session, in the folder of the project it began in.
    fn transcript_of(&self, session: &str) -> PathBuf {
        self.fixture
            .root
            .join("projects/-work")
            .join(session)
            .with_extension("jsonl")
    }

    /// What the plugin's hooks tell the session on the event, given its own fields.
    fn told_on(&self, session: &str, event: (&str, &str), own_fields: &str) -> io::Result<String> {
        told_by(self.hooks_on(session, event, own_fields)?)
    }

    /// The plugin's hooks for the session on the event, given the event's input as Claude Code 2.1.358 writes it, its own fields after the common ones.
    fn hooks_on(
        &self,
        session: &str,
        (event, told): (&str, &str),
        own_fields: &str,
    ) -> io::Result<Vec<PluginHook>> {
        let input = self.fixture.root.join(HOOK_INPUT_FILE);
        fs::write(
            &input,
            format!(
                r#"{{"session_id":"{session}","transcript_path":"{}","cwd":"/work","hook_event_name":"{event}",{own_fields}}}"#,
                self.transcript_of(session).display()
            ),
        )?;
        let mut hooks = plugin_hooks(&self.fixture, event, told)?;
        for hook in &mut hooks {
            hook.command.envs(self.variables_of(session));
            if !self.has_a_messaging_socket {
                hook.command.env_remove(MESSAGING_SOCKET);
            }
            hook.command = self.claude_code.running(&hook.command);
            hook.command
                .current_dir(Self::working_directory_under(&self.fixture.root))
                .stdin(fs::File::open(&input)?);
        }
        Ok(hooks)
    }

    /// Tells the plugin that the tool `join` answered the session's agent, both as JSON texts, on the server that this Claude Code runs, started for the session where it runs none, which says from then on as whom it joined.
    fn joined(&self, session: &str, asked: &str, answer: &str) -> io::Result<String> {
        if self.notes_its_servers_for(session) && self.noted_server().is_none() {
            self.start_of_the_server_of(session)?;
        }
        let told = self.told_on(
            session,
            (TOOL_SUCCEEDED, JOIN_TOOL),
            &fields_of_an_answered_join(asked, answer),
        )?;
        if let Some((name, _)) = self.noted_server()
            && !told.is_empty()
        {
            self.its_server_says(&said_by_a_member(&name))?;
        }
        Ok(told)
    }

    /// Whether the plugin notes the servers of the session where a later hook of this Claude Code finds them.
    fn notes_its_servers_for(&self, session: &str) -> bool {
        let keeps_files = self
            .data_directory_told
            .as_ref()
            .is_some_and(|directory| !directory.as_os_str().is_empty());
        keeps_files
            && !session.is_empty()
            && !matches!(self.claude_code, ClaudeCode::AnotherProcess)
    }

    /// The name and the process id that the plugin noted of the server of this Claude Code, none where it noted none that runs.
    fn noted_server(&self) -> Option<(String, String)> {
        let note = fs::read_to_string(self.server_file_of(self.claude_code)).ok()?;
        let mut lines = note.lines();
        Some((lines.next()?.to_owned(), lines.next()?.to_owned()))
    }

    /// Has the stand-in for the bridge say this of the server that the plugin noted, where it noted one.
    fn its_server_says(&self, said: &str) -> io::Result<()> {
        self.noted_server().map_or(Ok(()), |(_, process_id)| {
            fs::write(self.home().join(format!("{SAID_BY}{process_id}")), said)
        })
    }

    /// Tells the plugin that the session joined under the name it asked for, with nothing unusual about it.
    fn joined_as(&self, session: &str, name: &str) -> io::Result<String> {
        self.joined(
            session,
            &json!({"name": name}).to_string(),
            &json!({"joined": name}).to_string(),
        )
    }

    /// Tells the plugin that the session joined under the name on a server started for it, which says that it is in the network.
    fn joined_in(&self, network: &str, session: &str, name: &str) -> io::Result<String> {
        self.start_of_the_server_of(session)?;
        self.its_server_says(&said_by_a_member_of(network, name))?;
        self.joined_as(session, name)
    }

    /// How the session's server ends as Claude Code starts it, and the arguments that `estafette` was given for it.
    fn start_of_the_server_of(&self, session: &str) -> io::Result<(Output, String)> {
        let arguments = self
            .fixture
            .root
            .join(common::HOME_DIRECTORY)
            .join(ESTAFETTE_ARGUMENTS_FILE);
        fs::write(&arguments, "")?;
        let mut server = plugin_server(&self.fixture)?;
        server.envs(self.variables_of(session));
        let ended = self
            .claude_code
            .running(&server)
            .current_dir(Self::working_directory_under(&self.fixture.root))
            .output_within(COMMAND_ENDS_WITHIN)?;
        let given: String = fs::read_to_string(arguments)?
            .split_inclusive('\n')
            .filter(|run| *run != "help mcp\n")
            .collect();
        let name = given
            .split([' ', '\0', '\n'])
            .skip_while(|word| *word != "--name")
            .nth(1);
        self.its_server_says(
            &name.map_or_else(|| SAID_BY_A_WAITING_SERVER.to_owned(), said_by_a_member),
        )?;
        Ok((ended, given))
    }

    /// The arguments the plugin gives `estafette` as Claude Code starts the session's server, the keeper among them.
    fn all_arguments_of_the_server_of(&self, session: &str) -> io::Result<String> {
        let (ended, given) = self.start_of_the_server_of(session)?;
        if !ended.status.success() || !ended.stderr.is_empty() {
            return Err(io::Error::other(format!("the server failed: {ended:?}")));
        }
        Ok(given)
    }

    /// What Claude Code has on standard error where the plugin starts no server for the session, and none where it starts one.
    fn why_no_server_starts_for(&self, session: &str) -> io::Result<Option<String>> {
        let (ended, given) = self.start_of_the_server_of(session)?;
        Ok((!ended.status.success() && given.is_empty())
            .then(|| String::from_utf8_lossy(&ended.stderr).into_owned()))
    }

    /// The arguments the plugin gives `estafette` as Claude Code starts the session's server, less the keeper beside it, which every start names.
    fn arguments_of_the_server_of(&self, session: &str) -> io::Result<String> {
        let given = self.all_arguments_of_the_server_of(session)?;
        without_the_keeper(&given, &self.keeper())
            .ok_or_else(|| io::Error::other(format!("the server was told of no keeper: {given:?}")))
    }

    /// The home directory, by what the person's environment names.
    fn home(&self) -> PathBuf {
        self.persons_variables
            .iter()
            .find(|(variable, _)| *variable == HOME)
            .map_or_else(
                || self.fixture.root.join(common::HOME_DIRECTORY),
                |(_, home)| home.into(),
            )
    }

    /// Where the keeper stands beside the program.
    fn keeper(&self) -> PathBuf {
        self.home()
            .join(INSTALLED_PROGRAMS_UNDER_HOME)
            .join(KEEPER_PROGRAM)
    }

    /// What a session is told that no message appears to, with the doctor at the path where the installer puts it, which is the one that the plugin finds here.
    fn told_that_no_message_appears(&self) -> String {
        told_that_no_message_appears(
            &self
                .home()
                .join(INSTALLED_PROGRAMS_UNDER_HOME)
                .join(BRIDGE_PROGRAM)
                .display()
                .to_string(),
        )
    }
}

/// What a session is told that no message appears to, with the bridge as a shell is given it.
fn told_that_no_message_appears(bridge: &str) -> String {
    format!(
        "No message appears here by itself; read `inbox` whenever you pause, and tell your user that `! {bridge} doctor` says what is missing."
    )
}

/// The arguments of a server's start, each ended by one character, without the option that names the keeper right after the first of them, or none where they name no such keeper there.
fn without_the_keeper(arguments: &str, keeper: &Path) -> Option<String> {
    let after_the_command = arguments.strip_prefix("mcp")?;
    let end_of_an_argument = after_the_command.chars().next()?;
    let naming_the_keeper = format!(
        "{end_of_an_argument}--keeper{end_of_an_argument}{}",
        keeper.display()
    );
    after_the_command
        .strip_prefix(&naming_the_keeper)
        .map(|others| format!("mcp{others}"))
}

const SESSION: &str = "9beb6038-7a9b-4b63-bba5-36473adcbe54";

#[test]
fn one_plugin_a_harness_18_a_resumed_session_has_its_server_started_under_the_name_it_joined_with()
{
    let machine = PluginMachine::new().unwrap();

    let told = machine.joined_as(SESSION, "anna").unwrap();

    assert_eq!(told, beside_an_answered_join(&SHOWN_AND_ANSWERED));
    assert_eq!(
        machine.arguments_of_the_server_of(SESSION).unwrap(),
        "mcp --name anna\n"
    );
}

/// Each server is told of the keeper that stands beside its program, whatever the session was handed.
#[test]
fn the_program_keeps_no_identity_file_13_each_server_is_told_of_the_keeper_beside_its_program() {
    for handed in all_that_a_session_may_be_handed() {
        let mut machine = PluginMachine::new().unwrap();
        let keeper = machine.keeper();
        machine.persons_variables = handed;
        machine.joined_as(SESSION, "anna").unwrap();

        let words = [OTHER_SESSION, SESSION]
            .map(|session| machine.all_arguments_of_the_server_of(session).unwrap());

        assert_eq!(
            words,
            [
                format!("mcp --keeper {}\n", keeper.display()),
                format!("mcp --keeper {} --name anna\n", keeper.display()),
            ],
            "handed {} variables",
            machine.persons_variables.len()
        );
    }
}

/// Every combination of a member's key and an invitation that a session is handed by its environment.
fn all_that_a_session_may_be_handed() -> [Vec<(&'static str, OsString)>; 4] {
    let a_key = (Variable::MemberKey.name(), OsString::from(member_key()));
    let an_invitation = (INVITATION_VARIABLE, OsString::from(AN_INVITATION));
    [
        vec![],
        vec![a_key.clone()],
        vec![an_invitation.clone()],
        vec![a_key, an_invitation],
    ]
}

/// A program that takes no keeper, as every release that came without one, is told of by its age alone, whatever the session was handed, and by the key it ignores where one is handed to it.
#[test]
fn the_program_keeps_no_identity_file_13_a_program_that_takes_no_keeper_is_not_started_whatever_the_session_was_handed()
 {
    for (program, takes_a_handed_key) in [
        (ESTAFETTE_0_1_0, false),
        (ESTAFETTE_0_2_2, false),
        (ESTAFETTE_0_4_0, false),
        (ESTAFETTE_0_5_0, true),
        (ESTAFETTE_THAT_FAILS, false),
    ] {
        for handed in all_that_a_session_may_be_handed() {
            let mut machine = PluginMachine::new().unwrap();
            install_program(&machine.fixture, ESTAFETTE_PROGRAM, program).unwrap();
            machine.has_no(KEEPER_PROGRAM).unwrap();
            let is_handed_a_key = handed
                .iter()
                .any(|(variable, _)| *variable == Variable::MemberKey.name());
            machine.persons_variables = handed;
            let told = if is_handed_a_key && !takes_a_handed_key {
                A_PROGRAM_THAT_IGNORES_THE_KEY_IS_TOLD_OF
            } else {
                AN_OLDER_PROGRAM_IS_TOLD_OF
            };

            assert_eq!(
                machine.why_no_server_starts_for(SESSION).unwrap(),
                Some(told.to_owned()),
                "{program}"
            );
            assert_eq!(
                [NEW_SESSION, "resume", "fork"]
                    .map(|source| { machine.told_at_the_start_of(OTHER_SESSION, source).unwrap() }),
                [told; 3],
                "{program}"
            );
        }
    }
}

/// Answers as a keeper of the version given does, whose doctor prints one line, its own arguments and the member's key, the session's mark and the network's name where it has them, and ends with the status given.
fn keeper_of(version: &str, status_of_its_doctor: i32) -> String {
    keeper_whose_doctor(
        version,
        &format!(
            "echo \"pass  the keeper's own $*${{ESTAFETTE_KEY:-}}${{ESTAFETTE_SESSION:-}}${{ESTAFETTE_NETWORK:-}}\"; exit {status_of_its_doctor}"
        ),
    )
}

/// A keeper that tells the version and whose doctor does what the shell is told.
fn keeper_whose_doctor(version: &str, does: &str) -> String {
    format!(
        "#!/bin/sh\ncase \"$*\" in\n--version) echo 'estafette-keeper {version}' ;;\ndoctor) {does} ;;\nesac\n"
    )
}

/// How the doctor's line on the keeper begins, with `ok` or `FAIL` before it.
const KEEPER_CHECK: &str = "keeper of this version found";
const WHAT_THE_KEEPERS_DOCTOR_PRINTS: &str = "pass  the keeper's own doctor\n";
/// What a person is told to do where the keeper is not as it should be.
const HOW_A_KEEPER_IS_INSTALLED: &str = "the line that installs it is `curl -fsSL https://raw.githubusercontent.com/the-agents-of-anarchy/estafette/main/install.sh | sh`; run it and open a new session, and if that has no estafette tools, type `/mcp reconnect plugin:estafette:estafette`, since Claude Code leaves a server alone for 15 minutes after it failed";

/// What the doctor of the bridge says of the keeper and after its own report, where the programs stand as given and the variables hold what they do.
fn told_by_the_doctor_of_the_keeper(
    fixture: &Fixture,
    handed: &[(&str, &str)],
) -> io::Result<(Option<String>, String)> {
    let told = fixture
        .bridge()
        .envs(handed.iter().copied())
        .arg("doctor")
        .output_within(COMMAND_ENDS_WITHIN)?;
    let report = String::from_utf8_lossy(&told.stdout).into_owned();
    let of_the_keeper = report
        .lines()
        .find(|line| line.contains(KEEPER_CHECK))
        .map(str::to_owned);
    let after_the_report = report
        .split_once("dropped frames: ")
        .and_then(|(_, last_line_on)| last_line_on.split_once('\n'))
        .map_or_else(String::new, |(_, after)| after.to_owned());
    Ok((of_the_keeper, after_the_report))
}

/// The doctor passes a keeper of its own version beside the first program that the plugin finds, in the home directory's place for installed programs and then along `PATH`, and goes on with that keeper's doctor, which gets no member's key and no session's mark.
#[test]
fn the_program_keeps_no_identity_file_10_the_doctor_passes_a_keeper_of_its_version_and_runs_its_doctor()
 {
    let own_version = env!("CARGO_PKG_VERSION");
    let key = member_key();

    for (version_at_home, version_on_the_search_path) in [
        (Some(own_version), None),
        (None, Some(own_version)),
        (Some(own_version), Some("0.0.1")),
    ] {
        let fixture = Fixture::new().unwrap();
        let on_the_search_path = fixture.root.join("programs-on-the-search-path");
        fs::create_dir(&on_the_search_path).unwrap();
        for (directory, version) in [
            (installed_programs_of(&fixture).unwrap(), version_at_home),
            (on_the_search_path.clone(), version_on_the_search_path),
        ] {
            if let Some(version) = version {
                install_program_in(&directory, ESTAFETTE_PROGRAM, "#!/bin/sh\n").unwrap();
                install_program_in(&directory, KEEPER_PROGRAM, &keeper_of(version, 0)).unwrap();
            }
        }
        let search_path = format!("{SYSTEM_PROGRAMS_PATH}:{}", on_the_search_path.display());
        let path = (Variable::SearchPath.name(), search_path.as_str());

        let mark = (Variable::SessionMark.name(), "a-mark");
        for handed in [
            &[path][..],
            &[path, (Variable::MemberKey.name(), &key), mark],
        ] {
            assert_eq!(
                told_by_the_doctor_of_the_keeper(&fixture, handed).unwrap(),
                (
                    Some(format!("ok    {KEEPER_CHECK}")),
                    WHAT_THE_KEEPERS_DOCTOR_PRINTS.to_owned()
                ),
                "at home: {version_at_home:?}, on the search path: {version_on_the_search_path:?}, a key handed: {}",
                handed.len() > 1
            );
        }
    }
}

/// Where the keeper is not as the session needs it, the doctor says what is wrong and what to do, and goes on with the doctor of a keeper that runs.
#[test]
fn the_program_keeps_no_identity_file_10_the_doctor_fails_a_keeper_that_is_missing_mute_or_of_another_version()
 {
    let of_another_version = keeper_of("0.0.1", 0);
    let of_no_version = keeper_of("", 0);
    let a_program = "#!/bin/sh\n";
    for (program, keeper, fault, prints) in [
        (
            None,
            None,
            "no estafette can be run in ~/.local/bin or in a directory of `PATH`",
            "",
        ),
        (
            Some(a_program),
            None,
            "no estafette-keeper can be run at @, beside estafette",
            "",
        ),
        (
            Some(a_program),
            Some(of_no_version.as_str()),
            "@ does not tell its version",
            "",
        ),
        (
            Some(a_program),
            Some(of_another_version.as_str()),
            concat!(
                "@ is of version 0.0.1, and this program of ",
                env!("CARGO_PKG_VERSION")
            ),
            WHAT_THE_KEEPERS_DOCTOR_PRINTS,
        ),
    ] {
        let fixture = Fixture::new().unwrap();
        for (name, script) in [(ESTAFETTE_PROGRAM, program), (KEEPER_PROGRAM, keeper)] {
            if let Some(script) = script {
                install_program(&fixture, name, script).unwrap();
            }
        }
        let place = installed_programs_of(&fixture)
            .unwrap()
            .join(KEEPER_PROGRAM);
        let fault = fault.replace('@', &place.display().to_string());

        assert_eq!(
            told_by_the_doctor_of_the_keeper(&fixture, &[]).unwrap(),
            (
                Some(format!(
                    "FAIL  {KEEPER_CHECK}: {fault}; {HOW_A_KEEPER_IS_INSTALLED}"
                )),
                prints.to_owned()
            )
        );
    }
}

/// The doctor says nothing of a keeper that is missing where a key and an invitation are both handed, and fails it where either is not, or holds blanks alone.
#[test]
fn the_program_keeps_no_identity_file_10_the_doctor_misses_no_keeper_beside_a_handed_key_and_network()
 {
    let fixture = Fixture::new().unwrap();
    install_program(&fixture, ESTAFETTE_PROGRAM, "#!/bin/sh\n").unwrap();
    let key = member_key();

    for (key, invitation, is_missed) in [
        (key.as_str(), AN_INVITATION, false),
        (key.as_str(), " ", true),
        ("", AN_INVITATION, true),
    ] {
        let handed = [
            (Variable::MemberKey.name(), key),
            (INVITATION_VARIABLE, invitation),
        ];
        let (of_the_keeper, after_the_report) =
            told_by_the_doctor_of_the_keeper(&fixture, &handed).unwrap();

        assert_eq!(
            (of_the_keeper.is_some(), after_the_report.as_str()),
            (is_missed, ""),
            "invitation: {invitation:?}"
        );
    }
}

/// A session that is handed both its key and its network has its server started without a keeper where none can be run, and hears nothing of that; blanks alone hand over neither.
#[test]
fn the_program_keeps_no_identity_file_13_a_session_handed_key_and_network_starts_without_a_keeper_and_none_handed_less_does()
 {
    let key = member_key();
    for (key, invitation, cannot_start_without_a_keeper) in [
        (key.as_str(), AN_INVITATION, false),
        (key.as_str(), "", true),
        (key.as_str(), " \n", true),
        ("", AN_INVITATION, true),
        (" \n", AN_INVITATION, true),
    ] {
        let mut machine = PluginMachine::new().unwrap();
        machine.has_no(KEEPER_PROGRAM).unwrap();
        machine.persons_variables = vec![
            (Variable::MemberKey.name(), key.into()),
            (INVITATION_VARIABLE, invitation.into()),
        ];
        let told = cannot_start_without_a_keeper.then(|| machine.told_of_the_missing_keeper());
        let handed = format!("key: {}, invitation: {invitation:?}", key.trim().len());

        assert_eq!(
            [NEW_SESSION, "resume", "fork"]
                .map(|source| machine.told_at_the_start_of(SESSION, source).unwrap()),
            std::array::from_fn(|_| told.clone().unwrap_or_default()),
            "{handed}"
        );
        if cannot_start_without_a_keeper {
            assert_eq!(
                machine.why_no_server_starts_for(SESSION).unwrap(),
                told,
                "{handed}"
            );
        } else {
            machine.joined_as(SESSION, "anna").unwrap();
            assert_eq!(
                machine.all_arguments_of_the_server_of(SESSION).unwrap(),
                "mcp --name anna\n",
                "{handed}"
            );
        }
    }
}

/// Leaves in the place of the keeper what cannot be run.
type LeavesNoKeeper = fn(&Path) -> io::Result<()>;

/// Where no keeper can be run beside the program, the session is told so at each start as it is of an older program, and no server starts.
#[test]
fn the_program_keeps_no_identity_file_13_a_keeper_that_cannot_be_run_is_told_of_as_an_older_program_is()
 {
    let ways_to_lack_it: [LeavesNoKeeper; 3] = [
        |keeper| fs::remove_file(keeper),
        |keeper| fs::set_permissions(keeper, fs::Permissions::from_mode(PRIVATE_FILE_MODE)),
        |keeper| fs::remove_file(keeper).and_then(|()| fs::create_dir(keeper)),
    ];
    for leaves_no_keeper in ways_to_lack_it {
        let machine = PluginMachine::new().unwrap();
        leaves_no_keeper(&machine.keeper()).unwrap();
        let told = machine.told_of_the_missing_keeper();

        assert_eq!(
            [NEW_SESSION, "resume", "fork"]
                .map(|source| machine.told_at_the_start_of(SESSION, source).unwrap()),
            std::array::from_fn(|_| told.clone())
        );
        assert_eq!(
            machine.why_no_server_starts_for(SESSION).unwrap(),
            Some(told)
        );
    }
}

/// The variable that names the directory the cards are kept in.
const CARDS_DIRECTORY: &str = Variable::CardsDirectory.name();

/// Two members of one machine that joined one after the other as `CARD`, each by a card of its own.
fn two_members_that_joined_under_one_name(
    fixture: &mut Fixture,
) -> Result<[common::Member; 2], Box<dyn std::error::Error>> {
    fixture.type_to_the_keeper(&["network", "create", NETWORK])?;
    let [cards, other_cards] = ["cards", "other-cards"].map(|name| fixture.root.join(name));
    let card_of = |cards: &Path, name: &str| cards.join(NETWORK).join(name).with_extension("yaml");

    fixture.variables = vec![(CARDS_DIRECTORY, cards.clone().into())];
    fixture.type_to_the_keeper(&["create", CARD])?;
    let first = fixture.spawn_claimed_member(CARD)?;

    fixture.variables = vec![(CARDS_DIRECTORY, other_cards.clone().into())];
    fixture.type_to_the_keeper(&["create", CARD])?;
    fs::copy(card_of(&cards, CARD), card_of(&other_cards, OTHER_CARD))?;
    let second = fixture.spawn_claimed_member(CARD)?;
    Ok([first, second])
}

#[test]
fn one_plugin_a_harness_18_the_name_kept_is_the_one_asked_for_whatever_the_others_know_the_session_by()
 {
    let mut fixture = Fixture::new().unwrap();
    let [first, mut second] = two_members_that_joined_under_one_name(&mut fixture).unwrap();
    let known_as = second.claimed.pointer("/joined").cloned().unwrap();
    assert_ne!(known_as, json!(CARD), "{}", second.claimed);
    let joined_again = second.call("join", &json!({"name": known_as})).unwrap();

    for (asked, answer, name) in [
        (json!({"name": CARD}).to_string(), &first.claimed, CARD),
        (json!({"name": CARD}).to_string(), &second.claimed, CARD),
        (json!({"name": known_as}).to_string(), &joined_again, CARD),
        (
            format!(
                r#"{{"description":"says }},\"tool_input\":{{\"name\":\"eva\"","new":true,"name":"{CARD}"}}"#
            ),
            &first.claimed,
            CARD,
        ),
        (
            r#"{"name":"anna-2"}"#.to_owned(),
            &json!({"joined": "anna-2"}),
            "anna-2",
        ),
    ] {
        let machine = PluginMachine::new().unwrap();
        machine
            .joined(SESSION, &asked, &answer.to_string())
            .unwrap();

        assert_eq!(
            machine.arguments_of_the_server_of(SESSION).unwrap(),
            format!("mcp --name {name}\n"),
            "{asked} {answer}"
        );
    }
}

#[test]
fn one_plugin_a_harness_18_a_join_that_failed_keeps_no_name_and_leaves_the_one_kept_before() {
    let machine = PluginMachine::new().unwrap();

    machine
        .joined(SESSION, r#"{"name":"eva"}"#, &answer_of_a_name_in_use())
        .unwrap();
    assert_eq!(
        machine.arguments_of_the_server_of(SESSION).unwrap(),
        "mcp\n"
    );

    machine.joined_as(SESSION, "anna").unwrap();
    machine
        .joined(SESSION, r#"{"name":"eva"}"#, &answer_of_a_name_in_use())
        .unwrap();
    assert_eq!(
        machine.arguments_of_the_server_of(SESSION).unwrap(),
        "mcp --name anna\n"
    );
}

/// What estafette answers a join under a name that another session has.
fn answer_of_a_name_in_use() -> String {
    json!({ "code": "name_in_use", "message": NAME_IN_USE }).to_string()
}

const CLEARED_SESSION: &str = "bb02506b-7850-4464-b9b7-f573277b88cf";
const OTHER_SESSION: &str = "e3187759-bd67-410c-a643-3989032be741";
const FOURTH_SESSION: &str = "f54d6ac0-7c1d-4ec5-88b3-8176b4ba33b3";

impl PluginMachine {
    /// What the plugin tells as Claude Code ends the session for the reason, and goes on as another that starts so.
    fn switched(
        &self,
        (left, reason): (&str, &str),
        (entered, source): (&str, &str),
    ) -> io::Result<String> {
        Ok(self.told_at_the_end_of(left, reason)? + &self.told_at_the_start_of(entered, source)?)
    }

    fn told_at_the_end_of(&self, session: &str, reason: &str) -> io::Result<String> {
        self.told_on(
            session,
            ("SessionEnd", reason),
            &format!(r#""reason":"{reason}""#),
        )
    }

    fn told_at_the_start_of(&self, session: &str, source: &str) -> io::Result<String> {
        self.told_on(
            session,
            (SESSION_START, source),
            &format!(r#""source":"{source}""#),
        )
    }
}

#[test]
fn one_plugin_a_harness_18_a_cleared_session_keeps_the_name_under_its_new_id() {
    let machine = PluginMachine::new().unwrap();
    machine.joined_as(SESSION, "anna").unwrap();

    let told =
        [(SESSION, CLEARED_SESSION), (CLEARED_SESSION, OTHER_SESSION)].map(|(left, entered)| {
            machine
                .switched((left, "clear"), (entered, "clear"))
                .unwrap()
        });

    assert_eq!(told, [(); 2].map(|()| one_line(&SHOWN_AND_ANSWERED)));
    for session in [CLEARED_SESSION, OTHER_SESSION] {
        assert_eq!(
            machine.arguments_of_the_server_of(session).unwrap(),
            "mcp --name anna\n",
            "{session}"
        );
    }
}

/// What a `join` that was answered gives the agent beside its answer, where it gives the sentences.
fn beside_an_answered_join(sentences: &[&str]) -> String {
    format!(
        "{}\n",
        json!({"hookSpecificOutput": {"additionalContext": sentences.join(" "), "hookEventName": TOOL_SUCCEEDED}})
    )
}

#[test]
fn one_plugin_a_harness_18_each_answered_join_tells_the_agent_how_to_answer_a_message() {
    let machine = PluginMachine::new().unwrap();
    let known_as_another = json!({"joined": "anna-2", "note": "another anna is here, so the others know you as anna-2; join again as anna"});

    let told = [
        machine.joined_as(SESSION, "anna"),
        machine.joined_as(SESSION, "anna"),
        machine.joined(SESSION, r#"{"name":"anna"}"#, &known_as_another.to_string()),
    ]
    .map(Result::unwrap);

    assert_eq!(
        told,
        std::array::from_fn(|_| beside_an_answered_join(&SHOWN_AND_ANSWERED))
    );
}

#[test]
fn one_plugin_a_harness_18_a_refused_join_tells_the_agent_nothing_of_answering() {
    let machine = PluginMachine::new().unwrap();

    let told = [
        &answer_of_a_name_in_use(),
        r#"{"code":"name_unknown","message":"No member named `eva` is kept. If eva was a member before, tell your user, and do not join as eva. If the name is new, call `join` again with `new: true`."}"#,
    ]
    .map(|refusal| machine.joined(SESSION, r#"{"name":"eva"}"#, refusal).unwrap());

    assert_eq!(told, ["", ""]);
}

#[test]
fn one_plugin_a_harness_18_sessions_that_were_never_named_get_no_name_from_another() {
    let machine = PluginMachine::new().unwrap();
    machine.joined_as(SESSION, "anna").unwrap();
    machine
        .told_at_the_start_of(CLEARED_SESSION, "fork")
        .unwrap();

    machine
        .switched((CLEARED_SESSION, "clear"), (OTHER_SESSION, "clear"))
        .unwrap();

    for unnamed in [CLEARED_SESSION, OTHER_SESSION] {
        assert_eq!(
            machine.arguments_of_the_server_of(unnamed).unwrap(),
            "mcp\n",
            "{unnamed}"
        );
    }
}

#[test]
fn one_plugin_a_harness_18_two_sessions_cleared_at_once_each_keep_their_own_name() {
    for other_claude_code in [
        ClaudeCode::AnotherProcess,
        ClaudeCode::OnAnotherMachine,
        ClaudeCode::StartedApartWithTheSameId,
    ] {
        let mut machine = PluginMachine::new().unwrap();
        for (session, name) in [(SESSION, "anna"), (OTHER_SESSION, "ben")] {
            machine.joined_as(session, name).unwrap();
        }

        machine.told_at_the_end_of(SESSION, "clear").unwrap();
        machine.claude_code = other_claude_code;
        machine.told_at_the_end_of(OTHER_SESSION, "clear").unwrap();
        machine.claude_code = ClaudeCode::ThisProcess;
        machine
            .told_at_the_start_of(CLEARED_SESSION, "clear")
            .unwrap();

        assert_eq!(
            machine.arguments_of_the_server_of(CLEARED_SESSION).unwrap(),
            "mcp --name anna\n",
            "{other_claude_code:?}"
        );
    }
}

#[test]
fn claude_code_plugin_5_a_session_with_an_older_program_is_told_that_it_is_older_and_sent_to_no_join()
 {
    let machine = PluginMachine::new().unwrap();
    machine.joined_as(SESSION, "anna").unwrap();
    install_program(&machine.fixture, ESTAFETTE_PROGRAM, ESTAFETTE_0_2_2).unwrap();
    machine.why_no_server_starts_for(OTHER_SESSION).unwrap();

    let told = [(SESSION, OTHER_SESSION), (OTHER_SESSION, SESSION)].map(|(left, entered)| {
        machine
            .switched((left, "resume"), (entered, "resume"))
            .unwrap()
    });

    assert_eq!(told, [AN_OLDER_PROGRAM_IS_TOLD_OF; 2]);
}

#[test]
fn claude_code_plugin_5_a_session_with_no_program_installed_hears_at_a_resume_and_a_compaction_what_a_new_one_does()
 {
    let machine = PluginMachine::new().unwrap();
    machine.joined_as(SESSION, "anna").unwrap();
    machine.install(Programs::Absent).unwrap();
    let what_a_new_session_hears = machine
        .told_at_the_start_of(OTHER_SESSION, NEW_SESSION)
        .unwrap();

    let beside_the_named_server = machine
        .switched((SESSION, "resume"), (OTHER_SESSION, "resume"))
        .unwrap();
    machine
        .arguments_of_the_server_of(OTHER_SESSION)
        .unwrap_err();
    let beside_an_unnamed_server = machine
        .switched((OTHER_SESSION, "resume"), (SESSION, "resume"))
        .unwrap();
    let after_a_compaction = machine.told_at_the_start_of(SESSION, "compact").unwrap();

    assert_eq!(
        [
            beside_the_named_server,
            beside_an_unnamed_server,
            after_a_compaction
        ],
        std::array::from_fn(|_| what_a_new_session_hears.clone())
    );
}

#[test]
fn one_plugin_a_harness_18_a_session_whose_plugin_data_cannot_be_written_goes_on_unnamed_with_no_fault_told()
 {
    let machine = PluginMachine::new().unwrap();
    fs::write(machine.plugin_data(), "").unwrap();

    let told = [
        machine.joined_as(SESSION, "anna"),
        machine.switched((SESSION, "clear"), (CLEARED_SESSION, "clear")),
        machine.told_at_the_start_of(CLEARED_SESSION, "compact"),
    ]
    .map(Result::unwrap);

    assert_eq!(
        told,
        [&beside_an_answered_join(&SHOWN_AND_ANSWERED), "", ""]
    );
    assert_eq!(
        machine.arguments_of_the_server_of(SESSION).unwrap(),
        "mcp\n"
    );
}

const FILES_ASKED_FOR: &str = "files-asked-for";
/// Every program by which the plugin's script reaches a file.
const PROGRAMS_THAT_REACH_FILES: [&str; 5] = ["cat", "find", "mkdir", "mv", "rm"];
/// Reaches no file, tells which it was asked for, and passes on what it was given to read where it was asked for none.
const PROGRAM_THAT_REACHES_NO_FILE: &str = r#"#!/bin/sh
[ $# -eq 0 ] && exec /bin/cat
printf '%s %s\n' "${0##*/}" "$*" >>"$HOME/files-asked-for"
exit 1
"#;

#[test]
fn one_plugin_a_harness_18_without_a_data_directory_the_plugin_reaches_for_no_file_and_the_session_goes_on()
 {
    for told in [None, Some(PathBuf::new())] {
        let mut machine = PluginMachine::new().unwrap();
        machine.write_transcript_of(SESSION).unwrap();
        machine.data_directory_told.clone_from(&told);
        for program in PROGRAMS_THAT_REACH_FILES {
            install_program(&machine.fixture, program, PROGRAM_THAT_REACHES_NO_FILE).unwrap();
        }
        install_program(&machine.fixture, BRIDGE_PROGRAM, "#!/bin/sh\n").unwrap();

        let joined = machine.joined_as(SESSION, "anna").unwrap();
        let mut said = Vec::new();
        for reason in ["clear", "resume"] {
            said.push(machine.told_at_the_end_of(SESSION, reason).unwrap());
        }
        for (start, _) in BRIDGES_OF_EACH_START {
            said.push(machine.told_at_the_start_of(SESSION, start).unwrap());
        }
        let arguments = machine.arguments_of_the_server_of(SESSION).unwrap();

        let asked_for = fs::read_to_string(
            machine
                .fixture
                .root
                .join(common::HOME_DIRECTORY)
                .join(FILES_ASKED_FOR),
        )
        .unwrap_or_default();
        assert_eq!(asked_for, "", "{told:?}");
        assert_eq!(
            joined,
            beside_an_answered_join(&SHOWN_AND_ANSWERED),
            "{told:?}"
        );
        assert_eq!(said.concat(), "", "{told:?}");
        assert_eq!(arguments, "mcp\n", "{told:?}");
    }
}

impl PluginMachine {
    /// Where the plugin keeps the name of the server that a Claude Code of this process's id runs.
    fn server_file_of(&self, claude_code: ClaudeCode) -> PathBuf {
        let start = match self.starts_told_by {
            StartsToldBy::AStatusFile => claude_code.process_start().to_owned(),
            StartsToldBy::Ps => format!("MonDec29{}2026", claude_code.process_start()),
        };
        self.plugin_data().join("servers").join(format!(
            "{}-{start}-{}",
            claude_code.boot_mark(),
            claude_code.process_id()
        ))
    }

    /// Every file the plugin keeps, with its mode, and every directory it made for them.
    fn kept(&self) -> io::Result<Vec<(PathBuf, u32)>> {
        let mut found = Vec::new();
        let mut unread = vec![self.plugin_data()];
        while let Some(directory) = unread.pop() {
            for entry in fs::read_dir(&directory)? {
                let path = entry?.path();
                if path.is_dir() {
                    unread.push(path.clone());
                }
                found.push((path.clone(), mode_of(&path)?));
            }
        }
        found.sort();
        Ok(found)
    }
}

#[test]
fn one_plugin_a_harness_18_what_is_kept_is_one_file_a_named_session_that_the_person_alone_can_read()
{
    let machine = PluginMachine::new().unwrap();
    fs::create_dir_all(machine.plugin_data()).unwrap();

    machine.joined_as(SESSION, "anna").unwrap();
    machine
        .switched((SESSION, "clear"), (CLEARED_SESSION, "clear"))
        .unwrap();

    let names = machine.plugin_data().join("names");
    assert_eq!(
        machine.kept().unwrap(),
        [
            (names.clone(), PRIVATE_DIRECTORY_MODE),
            (names.join(SESSION), OWNER_ONLY_FILE_MODE),
            (names.join(CLEARED_SESSION), OWNER_ONLY_FILE_MODE),
            (
                machine.plugin_data().join("servers"),
                PRIVATE_DIRECTORY_MODE
            ),
            (
                machine.server_file_of(ClaudeCode::ThisProcess),
                OWNER_ONLY_FILE_MODE
            ),
            (
                machine.plugin_data().join("sessions-left"),
                PRIVATE_DIRECTORY_MODE
            ),
        ]
    );
}

#[test]
fn one_plugin_a_harness_18_a_name_that_cannot_be_written_whole_leaves_the_one_kept_before_and_nothing_else()
 {
    let machine = PluginMachine::new().unwrap();
    machine.joined_as(SESSION, "anna").unwrap();
    let kept = machine.kept().unwrap();
    install_program(&machine.fixture, "mv", "#!/bin/sh\nexit 1\n").unwrap();

    let told = machine.joined_as(SESSION, "ben").unwrap();

    assert_eq!(told, beside_an_answered_join(&SHOWN_AND_ANSWERED));
    assert_eq!(machine.kept().unwrap(), kept);
    assert_eq!(
        machine.arguments_of_the_server_of(SESSION).unwrap(),
        "mcp --name anna\n"
    );
}

#[test]
fn one_plugin_a_harness_18_a_session_whose_id_is_not_told_keeps_nothing() {
    let machine = PluginMachine::new().unwrap();
    fs::create_dir_all(machine.plugin_data()).unwrap();

    machine
        .joined("", r#"{"name":"anna"}"#, r#"{"joined":"anna"}"#)
        .unwrap();
    machine.switched(("", "clear"), ("", "clear")).unwrap();

    assert_eq!(machine.kept().unwrap(), []);
}

impl PluginMachine {
    fn write_transcript_of(&self, session: &str) -> io::Result<()> {
        let transcript = self.transcript_of(session);
        fs::create_dir_all(transcript.with_file_name(""))?;
        fs::write(transcript, "")
    }

    fn date_back_the_name_of(&self, session: &str) -> io::Result<()> {
        fs::File::open(self.plugin_data().join("names").join(session))?
            .set_times(FileTimes::new().set_modified(UNIX_EPOCH))
    }
}

#[test]
fn one_plugin_a_harness_18_a_name_is_forgotten_only_once_claude_code_has_long_deleted_its_session()
{
    let (deleted_long_ago, not_written_yet, resumable) =
        (CLEARED_SESSION, OTHER_SESSION, FOURTH_SESSION);
    let sessions = [deleted_long_ago, not_written_yet, resumable, SESSION];
    for act in ["join", "clear"] {
        let keep_a_name = |machine: &PluginMachine| {
            if act == "clear" {
                machine.switched((SESSION, "clear"), ("a-new-session", "clear"))
            } else {
                machine.joined_as(SESSION, "anna")
            }
        };
        let machine = PluginMachine::new().unwrap();
        for (session, name) in sessions.into_iter().zip(["cleo", "dan", "eva", "anna"]) {
            machine.joined_as(session, name).unwrap();
        }
        for session in [deleted_long_ago, resumable] {
            machine.date_back_the_name_of(session).unwrap();
        }
        machine.write_transcript_of(resumable).unwrap();
        let named = || {
            sessions.map(|session| machine.arguments_of_the_server_of(session).unwrap() != "mcp\n")
        };

        keep_a_name(&machine).unwrap();
        assert_eq!(
            named(),
            [true, true, true, true],
            "a {act} of a session whose own transcript is not found"
        );

        machine.write_transcript_of(SESSION).unwrap();
        keep_a_name(&machine).unwrap();
        assert_eq!(named(), [false, true, true, true], "a {act}");
    }
}

#[test]
fn one_plugin_a_harness_18_a_clear_in_a_directory_that_became_read_only_asks_for_a_reconnect() {
    let machine = PluginMachine::new().unwrap();
    for (session, name) in [(OTHER_SESSION, "ben"), (SESSION, "anna")] {
        machine.joined_as(session, name).unwrap();
    }
    machine.date_back_the_name_of(OTHER_SESSION).unwrap();
    machine.write_transcript_of(SESSION).unwrap();
    machine.told_at_the_end_of(SESSION, "clear").unwrap();
    let _read_only = KeptFromWriting::at_mode(
        READ_SEARCH_ONLY_DIRECTORY_MODE,
        ["names", "servers", "sessions-left"]
            .map(|directory| machine.plugin_data().join(directory))
            .to_vec(),
    )
    .unwrap();

    let told = [
        machine.joined_as(SESSION, "cleo"),
        machine.switched((SESSION, "clear"), (CLEARED_SESSION, "clear")),
    ]
    .map(Result::unwrap);

    assert_eq!(
        told,
        [
            beside_an_answered_join(&SHOWN_AND_ANSWERED),
            told_of_a_server_that_speaks_as("anna")
        ]
    );
    assert_eq!(
        machine.arguments_of_the_server_of(SESSION).unwrap(),
        "mcp --name anna\n"
    );
}

/// A person who goes to another session where the plugin can note nothing any more is told that the server is still that of the session left, whether the one entered has a name or not.
#[test]
fn one_plugin_a_harness_21_a_session_entered_where_nothing_can_be_noted_is_told_of_anothers_server()
{
    for kept in [None, Some("anna\nnetwork-team\n")] {
        let machine = PluginMachine::new().unwrap();
        machine.joined_as(OTHER_SESSION, BENS_NAME).unwrap();
        if let Some(kept) = kept {
            machine.keeps_as_the_name_of(SESSION, kept).unwrap();
        }
        fs::create_dir(machine.plugin_data().join("sessions-left")).unwrap();
        let _read_only = KeptFromWriting::at_mode(
            READ_SEARCH_ONLY_DIRECTORY_MODE,
            ["names", "servers", "sessions-left"]
                .map(|directory| machine.plugin_data().join(directory))
                .to_vec(),
        )
        .unwrap();

        assert_eq!(
            machine
                .told_as_the_person_switches(OTHER_SESSION, (SESSION, "resume"))
                .unwrap(),
            told_of_a_server_that_speaks_as(BENS_NAME),
            "{kept:?}"
        );
    }
}

impl PluginMachine {
    /// What the plugin tells as the person goes on in the running Claude Code with another session, resumed or branched off.
    fn told_as_the_person_switches(
        &self,
        left: &str,
        (entered, source): (&str, &str),
    ) -> io::Result<String> {
        self.switched((left, "resume"), (entered, source))
    }
}

const TOLD_THAT_MESSAGES_APPEAR: &str = "Messages appear here by themselves.";
const TOLD_HOW_TO_ANSWER: &str = "Answer a message the way it came: `from` absent, `mcp__plugin_estafette_estafette__send` to `from-name`; `from` present, `SendMessage`.";
const TOLD_HOW_TO_ANSWER_WHAT_INBOX_GIVES: &str = "What `inbox` gives came over estafette: answer it with `mcp__plugin_estafette_estafette__send`, to the name in `from`.";
const TOLD_WHAT_A_COMPACTION_LOST: &str = "Messages from other agents may have come that you no longer remember after this compaction. The estafette tool `inbox` with `last: 20` gives up to twenty that came since this session's server started; an empty answer may mean that the server was started again, not that none came.";
const TOLD_WHY_NONE_APPEARS: &str = "Messages from other agents will not appear by themselves in this session: Claude Code gives it no messaging socket that estafette can use, which needs Claude Code 2.1.228 or newer, or 2.1.248 or newer on a third-party provider or where feature flags are not fetched. If this Claude Code is older, tell the user to update it and to open a new session; if it is not, tell the user to type `/status`, which gives the reason under `Peer address`. Meanwhile, call the estafette tool `inbox` to see what came.";
const TOLD_THAT_THE_CONVERSATION_GOES_ON: &str = "This conversation goes on in a new session of Claude Code, whose estafette has not joined; if you were a member, call `join` with that name; it is refused as long as the first session still runs.";
const SHOWN_AND_ANSWERED: [&str; 2] = [TOLD_THAT_MESSAGES_APPEAR, TOLD_HOW_TO_ANSWER];

/// The moments of the list, one a row.
#[derive(Clone, Copy, Debug)]
enum Moment {
    StartsNew,
    Resumed,
    Forked,
    JoinAnswered,
    JoinRefused,
    Cleared,
    Compacted,
}

/// What is installed of the programs this plugin needs.
#[derive(Clone, Copy, Debug)]
enum Programs {
    OfThisPlugin,
    Older,
    WithoutHandedKeys,
    WithoutTheCard,
    WithoutTheBridge,
    WithoutTheKeeper,
    Absent,
}

impl Programs {
    /// Whether the plugin starts no server beside them, unless a session was handed both its key and its network.
    const fn start_no_server(self) -> bool {
        match self {
            Self::Older
            | Self::WithoutHandedKeys
            | Self::WithoutTheCard
            | Self::WithoutTheKeeper
            | Self::Absent => true,
            Self::OfThisPlugin | Self::WithoutTheBridge => false,
        }
    }
}

const INSTALLATIONS: [Programs; 6] = [
    Programs::OfThisPlugin,
    Programs::Older,
    Programs::WithoutTheCard,
    Programs::WithoutTheBridge,
    Programs::WithoutTheKeeper,
    Programs::Absent,
];

/// Whose the server beside the session says it is, before the moment, its network told where it is another than the session's; its own is that of a member of its name by the key at hand where the session's name is kept by another key.
#[derive(Clone, Copy, Debug)]
enum Server {
    ItsOwn,
    Anothers,
    Unnamed,
    ItsOwnWhoseMessagesNobodyTakesUp,
    OfItsNameInAnotherNetwork,
    RefusedAJoinInItsNetwork,
    RefusedAJoinInAnotherNetwork,
    AsksForItsName,
    AsksForAnothersName,
    RefusedItsName,
    Mute,
    MuteAndGivenNoName,
}

const SERVERS: [Server; 3] = [Server::ItsOwn, Server::Anothers, Server::Unnamed];
/// Those that say something else than the first three do, or nothing.
const FURTHER_SERVERS: [Server; 9] = [
    Server::ItsOwnWhoseMessagesNobodyTakesUp,
    Server::OfItsNameInAnotherNetwork,
    Server::RefusedAJoinInItsNetwork,
    Server::RefusedAJoinInAnotherNetwork,
    Server::AsksForItsName,
    Server::AsksForAnothersName,
    Server::RefusedItsName,
    Server::Mute,
    Server::MuteAndGivenNoName,
];

impl Server {
    /// The name the server says it has or asks for, none where it says none.
    const fn name_it_says(self) -> Option<&'static str> {
        match self {
            Self::ItsOwn
            | Self::ItsOwnWhoseMessagesNobodyTakesUp
            | Self::OfItsNameInAnotherNetwork
            | Self::AsksForItsName => Some(OWN_NAME),
            Self::Anothers | Self::AsksForAnothersName => Some(ANOTHERS_NAME),
            Self::Unnamed
            | Self::RefusedAJoinInItsNetwork
            | Self::RefusedAJoinInAnotherNetwork
            | Self::RefusedItsName
            | Self::Mute
            | Self::MuteAndGivenNoName => None,
        }
    }
}

/// What a server says of itself whose join at its start was refused.
const REFUSAL_OF_A_NAME: &str =
    "This session was started to join as anna and did not: another running session has that name.";

/// Whether Claude Code gave the session a messaging socket.
#[derive(Clone, Copy, Debug)]
enum Socket {
    Given,
    Withheld,
}

const SOCKETS: [Socket; 2] = [Socket::Given, Socket::Withheld];

/// Whether a name is kept for the session, or for the one it was forked from, and by which key that conversation joined.
#[derive(Clone, Copy, Debug)]
enum KeptName {
    Kept,
    KeptByAnotherKey,
    KeptByACardFileAndAKeyAtHand,
    Unkept,
}

const KEPT_NAMES: [KeptName; 4] = [
    KeptName::Kept,
    KeptName::KeptByAnotherKey,
    KeptName::KeptByACardFileAndAKeyAtHand,
    KeptName::Unkept,
];

/// One combination of everything the list chooses by.
#[derive(Clone, Copy, Debug)]
struct Situation {
    moment: Moment,
    programs: Programs,
    server: Server,
    socket: Socket,
    name: KeptName,
}

/// The servers to be looked at beside the programs: each where all programs are there, and the first three where what is missing is told of whatever a server says.
fn servers_beside(programs: Programs) -> impl Iterator<Item = Server> {
    let further = matches!(programs, Programs::OfThisPlugin).then_some(FURTHER_SERVERS);
    SERVERS.into_iter().chain(further.into_iter().flatten())
}

/// Every combination at the moment, those that cannot happen among them, less the cells of the table in `as-whom-at-each-moment.md`, whose own walk brings them about.
fn situations_at(moment: Moment) -> impl Iterator<Item = Situation> {
    INSTALLATIONS
        .into_iter()
        .flat_map(move |programs| {
            servers_beside(programs).flat_map(move |server| {
                SOCKETS.into_iter().flat_map(move |socket| {
                    KEPT_NAMES.into_iter().map(move |name| Situation {
                        moment,
                        programs,
                        server,
                        socket,
                        name,
                    })
                })
            })
        })
        .filter(|situation| !situation.is_a_cell_of_the_table())
}

const OWN_NAME: &str = "anna";
const ANOTHERS_NAME: &str = "ben";
const NETWORK_OF_THE_SESSION: &str = "team";
const NETWORK_OF_ANOTHER: &str = "local";
const SESSION_BEFORE: &str = "0c1d2e3f-5a6b-4c7d-8e9f-a0b1c2d3e4f5";

impl Situation {
    /// Whether the table of as whom a session speaks chooses by all that the combination holds.
    const fn is_a_cell_of_the_table(self) -> bool {
        matches!(
            (self.programs, self.socket),
            (Programs::OfThisPlugin, Socket::Given)
        ) && !matches!(self.server, Server::ItsOwnWhoseMessagesNobodyTakesUp)
            && !matches!(self.moment, Moment::StartsNew | Moment::JoinRefused)
    }

    /// Why Claude Code and the plugin never meet in this combination, where they never do.
    const fn why_it_cannot_happen(self) -> Option<&'static str> {
        match (self.moment, self.programs, self.server, self.name) {
            (
                _,
                _,
                Server::ItsOwn
                | Server::ItsOwnWhoseMessagesNobodyTakesUp
                | Server::AsksForItsName
                | Server::RefusedItsName
                | Server::Mute,
                KeptName::Unkept,
            ) => Some("a named server beside an unnamed session is another's"),
            (
                Moment::StartsNew,
                _,
                _,
                KeptName::Kept
                | KeptName::KeptByAnotherKey
                | KeptName::KeptByACardFileAndAKeyAtHand,
            ) => Some("a new session has no name yet"),
            (
                Moment::StartsNew,
                _,
                Server::Anothers | Server::AsksForAnothersName | Server::OfItsNameInAnotherNetwork,
                _,
            ) => Some("its server is its own"),
            (
                Moment::JoinAnswered | Moment::JoinRefused,
                Programs::Older
                | Programs::WithoutHandedKeys
                | Programs::WithoutTheCard
                | Programs::WithoutTheKeeper
                | Programs::Absent,
                _,
                _,
            ) => Some("without a server there is no join"),
            _ => None,
        }
    }

    /// What the list has the session read in this combination.
    fn told_by_the_list(self, machine: &PluginMachine) -> String {
        let at_a_start = matches!(
            self.moment,
            Moment::StartsNew | Moment::Resumed | Moment::Forked
        );
        let none_appears_at_a_start = match self.socket {
            Socket::Withheld if at_a_start => one_line(&[TOLD_WHY_NONE_APPEARS]),
            Socket::Withheld | Socket::Given => String::new(),
        };
        let has_a_key_at_hand = matches!(self.name, KeptName::KeptByACardFileAndAKeyAtHand);
        match self.programs {
            Programs::OfThisPlugin => none_appears_at_a_start + &self.told_by_its_column(machine),
            Programs::WithoutTheBridge if at_a_start => A_MISSING_BRIDGE_IS_TOLD_OF.to_owned(),
            Programs::WithoutTheBridge => String::new(),
            Programs::Older | Programs::WithoutHandedKeys if has_a_key_at_hand => {
                A_PROGRAM_THAT_IGNORES_THE_KEY_IS_TOLD_OF.to_owned()
            }
            Programs::Older
            | Programs::WithoutHandedKeys
            | Programs::WithoutTheCard
            | Programs::WithoutTheKeeper
            | Programs::Absent => machine.told_why_no_server_starts_beside(self.programs),
        }
    }

    /// The one column that holds at the moment.
    const fn column(self) -> Column {
        match self.moment {
            Moment::Forked => self.column_of_a_fork(),
            Moment::JoinAnswered => self.column_at_an_answered_join(),
            Moment::StartsNew
            | Moment::Resumed
            | Moment::JoinRefused
            | Moment::Cleared
            | Moment::Compacted => self.column_by_what_the_server_says(),
        }
    }

    /// The column of a fork, which has no name: its source's server is another's where that has one or was given one.
    const fn column_of_a_fork(self) -> Column {
        match (self.name_beside(), self.name) {
            (Some(_), _) => Column::AnothersServer,
            (None, KeptName::Kept) => Column::ConversationGoneOn,
            (
                None,
                KeptName::KeptByAnotherKey
                | KeptName::KeptByACardFileAndAKeyAtHand
                | KeptName::Unkept,
            ) => Column::NeverJoined,
        }
    }

    /// The column beside an answered `join`, by which the server first took its name or which the session's own member made, or else which another session's server answered.
    const fn column_at_an_answered_join(self) -> Column {
        match (self.server, self.name) {
            (
                Server::Unnamed
                | Server::RefusedAJoinInItsNetwork
                | Server::RefusedAJoinInAnotherNetwork
                | Server::MuteAndGivenNoName,
                _,
            )
            | (
                Server::ItsOwn
                | Server::ItsOwnWhoseMessagesNobodyTakesUp
                | Server::AsksForItsName
                | Server::RefusedItsName
                | Server::Mute,
                KeptName::Kept,
            ) => self.column_by_whether_messages_are_shown(),
            (_, KeptName::KeptByAnotherKey) => Column::ConversationOfAnotherKey,
            (_, KeptName::KeptByACardFileAndAKeyAtHand) => {
                Column::ConversationOfACardFileAndAKeyAtHand
            }
            (_, KeptName::Kept | KeptName::Unkept) => Column::AnothersServer,
        }
    }

    const fn column_by_whether_messages_are_shown(self) -> Column {
        match (self.server, self.socket) {
            (Server::ItsOwnWhoseMessagesNobodyTakesUp, _) | (_, Socket::Withheld) => {
                Column::JoinedAndNotAttached
            }
            (_, Socket::Given) => Column::JoinedAndAttached,
        }
    }

    const fn column_by_what_the_server_says(self) -> Column {
        match (self.name, self.server) {
            (KeptName::KeptByAnotherKey, _) => Column::ConversationOfAnotherKey,
            (KeptName::KeptByACardFileAndAKeyAtHand, _) => {
                Column::ConversationOfACardFileAndAKeyAtHand
            }
            (KeptName::Unkept, _) if self.server.name_it_says().is_none() => Column::NeverJoined,
            (KeptName::Unkept, _)
            | (
                KeptName::Kept,
                Server::Anothers
                | Server::AsksForAnothersName
                | Server::OfItsNameInAnotherNetwork
                | Server::Unnamed
                | Server::RefusedAJoinInAnotherNetwork,
            ) => Column::AnothersServer,
            (KeptName::Kept, Server::ItsOwn | Server::ItsOwnWhoseMessagesNobodyTakesUp) => {
                self.column_by_whether_messages_are_shown()
            }
            (KeptName::Kept, Server::RefusedAJoinInItsNetwork) => Column::NotJoined(None),
            (KeptName::Kept, Server::RefusedItsName) => Column::NotJoined(Some(REFUSAL_OF_A_NAME)),
            (KeptName::Kept, Server::MuteAndGivenNoName)
                if matches!(self.moment, Moment::Resumed) =>
            {
                Column::AnothersServer
            }
            (
                KeptName::Kept,
                Server::AsksForItsName | Server::Mute | Server::MuteAndGivenNoName,
            ) => Column::NoAnswer,
        }
    }

    /// The name of the server beside the session as far as the session is told of it, which a fork is told from the plugin's note where the server is mute.
    const fn name_beside(self) -> Option<&'static str> {
        if matches!((self.moment, self.server), (Moment::Forked, Server::Mute)) {
            Some(OWN_NAME)
        } else {
            self.server.name_it_says()
        }
    }

    /// How the session is told of a server that serves another member, in which network too where the names are alike.
    fn told_of_the_server_of_another_member(self) -> String {
        let is_kept =
            !matches!(self.moment, Moment::Forked) && !matches!(self.name, KeptName::Unkept);
        self.name_beside().map_or_else(
            || told_that_the_server_is_anothers(""),
            |name| {
                if is_kept && name == OWN_NAME {
                    told_that_the_server_is_anothers(&format!(
                        ": until a reconnect, messages shown and sent are `{name}`'s in the network `{NETWORK_OF_ANOTHER}`"
                    ))
                } else {
                    told_of_a_server_that_speaks_as(name)
                }
            },
        )
    }

    /// What the one column that holds has the session read at the moment.
    fn told_by_its_column(self, machine: &PluginMachine) -> String {
        let another = self.told_of_the_server_of_another_member();
        let none_appears = match self.socket {
            Socket::Given => &*machine.told_that_no_message_appears(),
            Socket::Withheld => TOLD_WHY_NONE_APPEARS,
        };
        let lost = [
            TOLD_WHAT_A_COMPACTION_LOST,
            TOLD_HOW_TO_ANSWER_WHAT_INBOX_GIVES,
        ];
        match (self.moment, self.column()) {
            (Moment::JoinRefused, _)
            | (Moment::Compacted, Column::NeverJoined)
            | (
                Moment::StartsNew | Moment::Resumed | Moment::Forked,
                Column::JoinedAndAttached
                | Column::JoinedAndNotAttached
                | Column::NoAnswer
                | Column::NeverJoined,
            ) => String::new(),
            (Moment::JoinAnswered, Column::ConversationOfAnotherKey) => {
                beside_an_answered_join(&[&told_of_a_conversation_of_another_key(OWN_NAME)])
            }
            (_, Column::ConversationOfAnotherKey) => {
                one_line(&[&told_of_a_conversation_of_another_key(OWN_NAME)])
            }
            (Moment::JoinAnswered, Column::ConversationOfACardFileAndAKeyAtHand) => {
                beside_an_answered_join(&[&told_of_a_conversation_without_a_handed_key(
                    OWN_NAME,
                    Beside::AnothersServer,
                    None,
                )])
            }
            (_, Column::ConversationOfACardFileAndAKeyAtHand) => {
                let beside = if self.server.name_it_says().is_some() {
                    Beside::AnothersServer
                } else {
                    Beside::AServerThatMayJoin
                };
                one_line(&[&told_of_a_conversation_without_a_handed_key(
                    OWN_NAME, beside, None,
                )])
            }
            (Moment::JoinAnswered, Column::AnothersServer) => {
                beside_an_answered_join(&[another.trim_end()])
            }
            (Moment::JoinAnswered, Column::JoinedAndNotAttached) => {
                beside_an_answered_join(&[none_appears, TOLD_HOW_TO_ANSWER_WHAT_INBOX_GIVES])
            }
            (Moment::JoinAnswered, _) => beside_an_answered_join(&SHOWN_AND_ANSWERED),
            (_, Column::AnothersServer) => another,
            (_, Column::ConversationGoneOn) => one_line(&[TOLD_THAT_THE_CONVERSATION_GOES_ON]),
            (_, Column::NotJoined(None)) => told_to_join_as(OWN_NAME),
            (_, Column::NotJoined(Some(refusal))) => one_line(&[refusal]),
            (Moment::Cleared, Column::JoinedAndAttached) => one_line(&SHOWN_AND_ANSWERED),
            (Moment::Cleared, Column::JoinedAndNotAttached) => {
                one_line(&[none_appears, TOLD_HOW_TO_ANSWER_WHAT_INBOX_GIVES])
            }
            (Moment::Cleared, Column::NoAnswer) => match self.socket {
                Socket::Given => one_line(&[TOLD_HOW_TO_ANSWER_WHAT_INBOX_GIVES]),
                Socket::Withheld => {
                    one_line(&[TOLD_WHY_NONE_APPEARS, TOLD_HOW_TO_ANSWER_WHAT_INBOX_GIVES])
                }
            },
            (Moment::Cleared, Column::NeverJoined) => match self.socket {
                Socket::Given => String::new(),
                Socket::Withheld => one_line(&[TOLD_WHY_NONE_APPEARS]),
            },
            (Moment::Compacted, Column::JoinedAndAttached) => {
                one_line(&[lost, SHOWN_AND_ANSWERED].concat())
            }
            (Moment::Compacted, Column::JoinedAndNotAttached) => {
                one_line(&[&lost[..], &[none_appears]].concat())
            }
            (Moment::Compacted, Column::NoAnswer) => one_line(&lost),
        }
    }
}

/// The columns of the list, in the order in which the first that fits holds.
#[derive(Clone, Copy, Debug)]
enum Column {
    ConversationOfAnotherKey,
    ConversationOfACardFileAndAKeyAtHand,
    ConversationGoneOn,
    AnothersServer,
    NeverJoined,
    /// With the server's own sentence where it was refused the name it was started with.
    NotJoined(Option<&'static str>),
    NoAnswer,
    JoinedAndNotAttached,
    JoinedAndAttached,
}

impl PluginMachine {
    /// Leaves installed what the situation has of the programs.
    fn install(&self, programs: Programs) -> io::Result<()> {
        match programs {
            Programs::OfThisPlugin => install_programs_of_this_plugin(&self.fixture),
            Programs::Older => install_program(&self.fixture, ESTAFETTE_PROGRAM, ESTAFETTE_0_2_2),
            Programs::WithoutHandedKeys => {
                install_program(&self.fixture, ESTAFETTE_PROGRAM, ESTAFETTE_0_4_0)
            }
            Programs::WithoutTheCard => install_program(
                &self.fixture,
                ESTAFETTE_PROGRAM,
                ESTAFETTE_THAT_TAKES_NO_CARD,
            ),
            Programs::WithoutTheBridge => self.has_no(BRIDGE_PROGRAM),
            Programs::WithoutTheKeeper => self.has_no(KEEPER_PROGRAM),
            Programs::Absent => {
                self.has_no(ESTAFETTE_PROGRAM)?;
                self.has_no(BRIDGE_PROGRAM)
            }
        }
    }

    /// What a session without a handed key is told where the programs start no server, and nothing beside those that start one.
    fn told_why_no_server_starts_beside(&self, programs: Programs) -> String {
        match programs {
            Programs::Older | Programs::WithoutHandedKeys | Programs::WithoutTheCard => {
                AN_OLDER_PROGRAM_IS_TOLD_OF.to_owned()
            }
            Programs::WithoutTheKeeper => self.told_of_the_missing_keeper(),
            Programs::Absent => BOTH_MISSING_PROGRAMS_ARE_TOLD_OF.to_owned(),
            Programs::OfThisPlugin | Programs::WithoutTheBridge => String::new(),
        }
    }

    /// What a session is told where no keeper can be run beside a program that asks for one.
    fn told_of_the_missing_keeper(&self) -> String {
        format!(
            "no estafette-keeper can be run at {}, beside estafette; the line that installs it is `curl -fsSL https://raw.githubusercontent.com/the-agents-of-anarchy/estafette/main/install.sh | sh`, to be run only on the user's word, and this session must be restarted afterwards. {THE_WAY_BACK}\n",
            self.keeper().display()
        )
    }

    /// Takes the program away from where the installer put it.
    fn has_no(&self, program: &str) -> io::Result<()> {
        fs::remove_file(installed_programs_of(&self.fixture)?.join(program))
    }

    /// A machine on which everything stands as the situation has it before its moment.
    fn in_the_situation(situation: Situation) -> io::Result<Self> {
        let mut machine = Self::new()?;
        match situation.name {
            KeptName::Kept => {
                machine.joined_in(NETWORK_OF_THE_SESSION, SESSION, OWN_NAME)?;
            }
            KeptName::KeptByACardFileAndAKeyAtHand => {
                machine.joined_in(NETWORK_OF_THE_SESSION, SESSION, OWN_NAME)?;
                machine.hands_the_key(Some(&member_key()));
                machine.joined_in(NETWORK_OF_THE_SESSION, OTHER_SESSION, OWN_NAME)?;
            }
            KeptName::KeptByAnotherKey => {
                machine.hands_the_key(Some(&member_key()));
                machine.joined_in(NETWORK_OF_THE_SESSION, SESSION, OWN_NAME)?;
                machine.hands_the_key(None);
                machine.joined_in(NETWORK_OF_THE_SESSION, OTHER_SESSION, OWN_NAME)?;
            }
            KeptName::Unkept => {}
        }
        match situation.server {
            Server::ItsOwn => {}
            Server::Anothers => {
                machine.joined_as(OTHER_SESSION, ANOTHERS_NAME)?;
            }
            Server::Unnamed => {
                machine.arguments_of_the_server_of(FOURTH_SESSION)?;
            }
            Server::ItsOwnWhoseMessagesNobodyTakesUp => {
                machine
                    .its_server_says(&said_by_a_member_nobody_takes_messages_up_for(OWN_NAME))?;
            }
            Server::OfItsNameInAnotherNetwork => {
                machine.joined_in(NETWORK_OF_ANOTHER, OTHER_SESSION, OWN_NAME)?;
                machine.its_server_says(&said_by_a_member_of(NETWORK_OF_ANOTHER, OWN_NAME))?;
            }
            Server::RefusedAJoinInItsNetwork | Server::RefusedAJoinInAnotherNetwork => {
                let network = if matches!(situation.server, Server::RefusedAJoinInItsNetwork) {
                    NETWORK_OF_THE_SESSION
                } else {
                    NETWORK_OF_ANOTHER
                };
                machine.arguments_of_the_server_of(FOURTH_SESSION)?;
                machine
                    .its_server_says(&format!("{SAID_BY_A_WAITING_SERVER}network {network}\n"))?;
            }
            Server::AsksForItsName => {
                machine.its_server_says(&said_by_a_server_that_asks_for(OWN_NAME))?;
            }
            Server::AsksForAnothersName => {
                machine.joined_as(OTHER_SESSION, ANOTHERS_NAME)?;
                machine.its_server_says(&said_by_a_server_that_asks_for(ANOTHERS_NAME))?;
            }
            Server::RefusedItsName => {
                machine.its_server_says(&said_by_a_refused_server(REFUSAL_OF_A_NAME))?;
            }
            Server::Mute => {
                machine.its_server_says("")?;
            }
            Server::MuteAndGivenNoName => {
                machine.arguments_of_the_server_of(FOURTH_SESSION)?;
                machine.its_server_says("")?;
            }
        }
        machine.has_a_messaging_socket = matches!(situation.socket, Socket::Given);
        machine.install(situation.programs)?;
        if situation.programs.start_no_server() {
            machine.why_no_server_starts_for(SESSION)?;
        }
        Ok(machine)
    }

    /// What the plugin tells the session as it reaches the situation's moment.
    fn told_on_reaching(&self, situation: Situation) -> io::Result<String> {
        match situation.moment {
            Moment::StartsNew => self.told_at_the_start_of(SESSION, NEW_SESSION),
            Moment::Resumed => self.switched((SESSION_BEFORE, "resume"), (SESSION, "resume")),
            Moment::Forked => self.switched((SESSION, "resume"), (CLEARED_SESSION, "fork")),
            Moment::JoinAnswered => {
                let name = situation.server.name_it_says().unwrap_or(OWN_NAME);
                if matches!(situation.server, Server::ItsOwnWhoseMessagesNobodyTakesUp) {
                    self.joined(
                        SESSION,
                        &json!({"name": name}).to_string(),
                        &json!({"joined": name, "attached": false}).to_string(),
                    )
                } else {
                    self.joined_as(SESSION, name)
                }
            }
            Moment::JoinRefused => {
                self.joined(SESSION, r#"{"name":"eva"}"#, &answer_of_a_name_in_use())
            }
            Moment::Cleared => self.switched((SESSION, "clear"), (CLEARED_SESSION, "clear")),
            Moment::Compacted => self.told_at_the_start_of(SESSION, "compact"),
        }
    }
}

/// The sentences a session reads together, as the one line the plugin writes them in.
fn one_line(sentences: &[&str]) -> String {
    format!("{}\n", sentences.join(" "))
}

/// Every situation at the moment in which the session reads other than the list says.
fn read_otherwise_than_the_list_says_at(moment: Moment) -> io::Result<Vec<String>> {
    read_otherwise_than_the_list_says_in(situations_at(moment))
}

/// Every one of the situations in which the session reads other than the list says.
fn read_otherwise_than_the_list_says_in(
    situations: impl Iterator<Item = Situation>,
) -> io::Result<Vec<String>> {
    let mut wrong = Vec::new();
    for situation in situations {
        if situation.why_it_cannot_happen().is_some() {
            continue;
        }
        let machine = PluginMachine::in_the_situation(situation)?;
        let told = machine.told_on_reaching(situation)?;
        if told != situation.told_by_the_list(&machine) {
            wrong.push(format!("{situation:?}: told {told:?}"));
        }
    }
    Ok(wrong)
}

#[test]
fn one_plugin_a_harness_21_a_session_that_starts_new_is_told_what_the_list_says() {
    assert_eq!(
        read_otherwise_than_the_list_says_at(Moment::StartsNew).unwrap(),
        Vec::<String>::new()
    );
}

#[test]
fn one_plugin_a_harness_21_a_resumed_session_is_told_what_the_list_says() {
    assert_eq!(
        read_otherwise_than_the_list_says_at(Moment::Resumed).unwrap(),
        Vec::<String>::new()
    );
}

#[test]
fn one_plugin_a_harness_21_a_forked_session_is_told_what_the_list_says() {
    assert_eq!(
        read_otherwise_than_the_list_says_at(Moment::Forked).unwrap(),
        Vec::<String>::new()
    );
}

#[test]
fn one_plugin_a_harness_21_at_an_answered_join_a_session_is_told_what_the_list_says() {
    assert_eq!(
        read_otherwise_than_the_list_says_at(Moment::JoinAnswered).unwrap(),
        Vec::<String>::new()
    );
}

#[test]
fn one_plugin_a_harness_21_at_a_refused_join_a_session_is_told_what_the_list_says() {
    assert_eq!(
        read_otherwise_than_the_list_says_at(Moment::JoinRefused).unwrap(),
        Vec::<String>::new()
    );
}

#[test]
fn one_plugin_a_harness_21_after_a_clear_a_session_is_told_what_the_list_says() {
    assert_eq!(
        read_otherwise_than_the_list_says_at(Moment::Cleared).unwrap(),
        Vec::<String>::new()
    );
}

#[test]
fn one_plugin_a_harness_21_after_a_compaction_a_session_is_told_what_the_list_says() {
    assert_eq!(
        read_otherwise_than_the_list_says_at(Moment::Compacted).unwrap(),
        Vec::<String>::new()
    );
}

#[test]
fn claude_code_plugin_5_the_hook_at_a_join_is_given_a_time_limit() {
    let fixture = Fixture::new().unwrap();

    let limits: Vec<Option<u64>> = plugin_hooks(&fixture, TOOL_SUCCEEDED, JOIN_TOOL)
        .unwrap()
        .iter()
        .map(|hook| hook.seconds_waited_for)
        .collect();

    assert_eq!(limits, [Some(LONGEST_WAIT_OF_A_SESSION_START_SECONDS)]);
}

/// Each hook that asks a server has a time limit, and the asking ends within it beside a server that is stopped.
#[test]
fn the_server_says_as_whom_10_a_look_ends_within_the_time_of_every_hook_that_makes_one_beside_a_server_that_is_silent()
 {
    let fixture = Fixture::new().unwrap();
    let limits: Vec<Option<u64>> = [
        ("SessionEnd", "clear"),
        ("SessionEnd", "resume"),
        (SESSION_START, "compact"),
        (TOOL_SUCCEEDED, JOIN_TOOL),
    ]
    .iter()
    .flat_map(|(event, told)| plugin_hooks(&fixture, event, told).unwrap())
    .map(|hook| hook.seconds_waited_for)
    .collect();
    let _held_open = listening_as_a_server(&fixture).unwrap();
    let began = Instant::now();

    let (status, printed, said) = told_whose_is(std::process::id(), &fixture).unwrap();

    let took = began.elapsed();
    assert_eq!((status, printed.as_str()), (Some(1), ""), "{said}");
    assert_eq!(limits, [Some(LONGEST_WAIT_OF_A_SESSION_START_SECONDS); 4]);
    assert!(
        took < Duration::from_secs(LONGEST_WAIT_OF_A_SESSION_START_SECONDS),
        "the look took {took:?}"
    );
}

/// What a session is told whose server speaks under another session's name.
fn told_of_a_server_that_speaks_as(name: &str) -> String {
    told_that_the_server_is_anothers(&format!(
        ": until a reconnect, messages shown and sent are `{name}`'s"
    ))
}

/// What a session is told whose server serves another member, with the words on whose its messages are.
fn told_that_the_server_is_anothers(whose_messages: &str) -> String {
    format!(
        "From this switch on, estafette here serves another session{whose_messages}. Before you send or call `join`, ask the user to type `/mcp reconnect plugin:estafette:estafette`: it gives this session its own server.\n"
    )
}

/// What a session that has a name is told whose server has none.
fn told_to_join_as(name: &str) -> String {
    format!(
        "Other agents reach this session once you call the estafette tool `join` with the name `{name}`.\n"
    )
}

#[test]
fn one_plugin_a_harness_18_a_named_session_entered_beside_an_unnamed_server_is_told_to_join_until_it_has()
 {
    let machine = PluginMachine::new().unwrap();
    machine.joined_as(SESSION, "anna").unwrap();
    machine.arguments_of_the_server_of(FOURTH_SESSION).unwrap();

    assert_eq!(
        [
            machine.told_as_the_person_switches(FOURTH_SESSION, (SESSION, "resume")),
            machine.switched((SESSION, "clear"), (CLEARED_SESSION, "clear")),
        ]
        .map(Result::unwrap),
        [told_to_join_as("anna"), told_to_join_as("anna")]
    );

    machine.joined_as(CLEARED_SESSION, "anna").unwrap();
    assert_eq!(
        machine
            .told_as_the_person_switches(CLEARED_SESSION, (SESSION, "resume"))
            .unwrap(),
        ""
    );
}

#[test]
fn one_plugin_a_harness_18_an_unnamed_session_entered_beside_an_unnamed_server_is_told_nothing() {
    let machine = PluginMachine::new().unwrap();
    machine.joined_as(SESSION, "anna").unwrap();
    machine.arguments_of_the_server_of(OTHER_SESSION).unwrap();

    for (reason, source) in [("resume", "resume"), ("resume", "fork"), ("clear", "clear")] {
        assert_eq!(
            machine
                .switched((OTHER_SESSION, reason), (FOURTH_SESSION, source))
                .unwrap(),
            "",
            "{source}"
        );
    }
}

#[test]
fn one_plugin_a_harness_18_a_session_entered_beside_anothers_server_is_told_under_whose_name_it_speaks()
 {
    for entered in [
        (OTHER_SESSION, "resume"),
        (FOURTH_SESSION, "resume"),
        (FOURTH_SESSION, "fork"),
    ] {
        let machine = PluginMachine::new().unwrap();
        machine.joined_as(OTHER_SESSION, "ben").unwrap();
        machine.arguments_of_the_server_of(SESSION).unwrap();
        machine.joined_as(SESSION, "anna").unwrap();

        assert_eq!(
            machine
                .told_as_the_person_switches(SESSION, entered)
                .unwrap(),
            told_of_a_server_that_speaks_as("anna"),
            "{entered:?}"
        );
        assert_eq!(
            machine
                .switched((entered.0, "clear"), (CLEARED_SESSION, "clear"))
                .unwrap(),
            told_of_a_server_that_speaks_as("anna"),
            "cleared from {entered:?}"
        );
    }
}

#[test]
fn one_plugin_a_harness_18_a_named_session_left_and_returned_to_beside_its_own_server_is_told_nothing()
 {
    for visited in [OTHER_SESSION, FOURTH_SESSION] {
        let machine = PluginMachine::new().unwrap();
        machine.joined_as(OTHER_SESSION, "ben").unwrap();
        machine.joined_as(SESSION, "anna").unwrap();
        machine.arguments_of_the_server_of(SESSION).unwrap();

        machine
            .told_as_the_person_switches(SESSION, (visited, "resume"))
            .unwrap();

        assert_eq!(
            machine
                .told_as_the_person_switches(visited, (SESSION, "resume"))
                .unwrap(),
            "",
            "{visited}"
        );
    }
}

#[test]
fn one_plugin_a_harness_18_a_reconnect_gives_the_server_the_name_of_the_session_it_happened_in() {
    for (visited, told_at_the_clear, told_on_return) in [
        (FOURTH_SESSION, String::new(), told_to_join_as("anna")),
        (
            OTHER_SESSION,
            one_line(&SHOWN_AND_ANSWERED),
            told_of_a_server_that_speaks_as("ben"),
        ),
    ] {
        let machine = PluginMachine::new().unwrap();
        machine.joined_as(OTHER_SESSION, "ben").unwrap();
        machine.joined_as(SESSION, "anna").unwrap();
        machine
            .told_as_the_person_switches(SESSION, (visited, "resume"))
            .unwrap();

        machine.arguments_of_the_server_of(visited).unwrap();

        assert_eq!(
            machine
                .switched((visited, "clear"), (CLEARED_SESSION, "clear"))
                .unwrap(),
            told_at_the_clear,
            "cleared from {visited}"
        );
        assert_eq!(
            machine
                .told_as_the_person_switches(CLEARED_SESSION, (SESSION, "resume"))
                .unwrap(),
            told_on_return,
            "{visited}"
        );
    }
}

#[test]
fn one_plugin_a_harness_18_a_join_under_the_name_of_anothers_server_is_not_kept_as_the_sessions_own()
 {
    let machine = PluginMachine::new().unwrap();
    machine.joined_as(SESSION, "anna").unwrap();
    machine
        .told_as_the_person_switches(SESSION, (FOURTH_SESSION, "resume"))
        .unwrap();

    machine.joined_as(FOURTH_SESSION, "anna").unwrap();

    assert_eq!(
        machine.arguments_of_the_server_of(FOURTH_SESSION).unwrap(),
        "mcp\n"
    );
    assert_eq!(
        machine.arguments_of_the_server_of(SESSION).unwrap(),
        "mcp --name anna\n"
    );
}

#[test]
fn one_plugin_a_harness_18_a_session_started_with_claude_code_is_told_nothing_of_an_earlier_claude_codes_server()
 {
    let mut machine = PluginMachine::new().unwrap();
    machine.claude_code = ClaudeCode::AnotherProcess;
    machine.joined_as(OTHER_SESSION, "ben").unwrap();
    machine.joined_as(SESSION, "anna").unwrap();
    machine.claude_code = ClaudeCode::ThisProcess;

    for (start, told) in [
        ((OTHER_SESSION, "resume"), String::new()),
        (
            (FOURTH_SESSION, "fork"),
            one_line(&[TOLD_THAT_THE_CONVERSATION_GOES_ON]),
        ),
    ] {
        assert_eq!(
            machine.told_at_the_start_of(start.0, start.1).unwrap(),
            told,
            "{start:?}"
        );
    }
}

/// A `join` that lands between two sessions is of the one that was left, so the one that is entered is told of another's server and keeps nothing.
#[test]
fn one_plugin_a_harness_18_a_join_that_lands_as_its_session_is_left_is_not_of_the_one_entered() {
    let machine = PluginMachine::new().unwrap();
    machine.arguments_of_the_server_of(OTHER_SESSION).unwrap();
    machine.told_at_the_end_of(OTHER_SESSION, "resume").unwrap();
    machine
        .its_server_says(&said_by_a_member(ANOTHERS_NAME))
        .unwrap();

    let told = machine.told_at_the_start_of(SESSION, "resume").unwrap();

    assert_eq!(told, told_of_a_server_that_speaks_as(ANOTHERS_NAME));
    assert_eq!(
        machine.arguments_of_the_server_of(SESSION).unwrap(),
        "mcp\n"
    );
}

/// A name that landed once its session was left is still that session's after one kept under the same name was entered with no session noted as left, whether one without a name or that very one had been entered before.
#[test]
fn the_server_says_as_whom_13_a_name_that_landed_late_is_kept_though_a_session_of_that_name_is_entered()
 {
    for entered_first in [SESSION, FOURTH_SESSION] {
        let machine = PluginMachine::new().unwrap();
        machine
            .keeps_as_the_name_of(FOURTH_SESSION, "anna\nnetwork-team\n")
            .unwrap();
        machine.arguments_of_the_server_of(OTHER_SESSION).unwrap();
        machine.told_at_the_end_of(OTHER_SESSION, "resume").unwrap();
        machine
            .its_server_says(&said_by_a_member_of(NETWORK_OF_THE_SESSION, ANNAS_NAME))
            .unwrap();
        machine
            .told_at_the_start_of(entered_first, "resume")
            .unwrap();

        machine
            .told_at_the_start_of(FOURTH_SESSION, "resume")
            .unwrap();
        machine
            .told_as_the_person_switches(FOURTH_SESSION, (OTHER_SESSION, "resume"))
            .unwrap();

        assert_eq!(
            machine.record_of_the_session(OTHER_SESSION).as_deref(),
            Some("anna\nnetwork-team\n"),
            "{entered_first}"
        );
        assert_eq!(machine.record_of_the_session(SESSION), None);
    }
}

/// A name that lands while a session with a name of its own is in was called there, so the session whose server it is does not become that member, whatever the name.
#[test]
fn the_server_says_as_whom_13_a_name_that_lands_while_a_named_session_is_in_is_kept_for_no_other() {
    type Moment = fn(&PluginMachine) -> io::Result<String>;
    let moments: [(&str, Moment); 3] = [
        ("compaction", |machine| {
            machine.told_at_the_start_of(SESSION, "compact")
        }),
        ("leaving", |machine| {
            machine.told_at_the_end_of(SESSION, "resume")
        }),
        ("clear", |machine| {
            machine.switched((SESSION, "clear"), (CLEARED_SESSION, "clear"))
        }),
    ];
    for (moment, comes) in moments {
        for (servers_member, name) in [
            (None, ANNAS_NAME),
            (None, "carl"),
            (Some(BENS_NAME), ANNAS_NAME),
            (Some(BENS_NAME), "carl"),
        ] {
            let machine =
                PluginMachine::with_anna_entered_beside_the_server_of(servers_member).unwrap();
            machine
                .its_server_says(&said_by_a_member_of(NETWORK_OF_THE_SESSION, name))
                .unwrap();

            comes(&machine).unwrap();

            assert_eq!(
                machine.record_of_the_session(SESSION).as_deref(),
                Some("anna\nnetwork-team\n"),
                "{moment} {servers_member:?} {name}"
            );
            assert_eq!(
                machine.record_and_next_server_of(OTHER_SESSION).unwrap(),
                record_and_server_of(servers_member),
                "{moment} {servers_member:?} {name}"
            );
        }
    }
}

/// A subagent's answered `join` is its session's, so no later hook takes its name for that of the session whose server it is.
#[test]
fn the_server_says_as_whom_13_a_subagents_answered_join_is_kept_for_its_session_alone() {
    type Moment = fn(&PluginMachine) -> io::Result<String>;
    let to_a_third: Moment =
        |machine| machine.switched((SESSION, "resume"), (FOURTH_SESSION, "resume"));
    let to_a_fork: Moment =
        |machine| machine.switched((SESSION, "resume"), (FOURTH_SESSION, "fork"));
    let compacted: Moment = |machine| machine.told_at_the_start_of(SESSION, "compact");
    for (chain, servers_member, name, goes_on) in [
        ("anna, to a third", None, ANNAS_NAME, to_a_third),
        (
            "anna beside ben, to a third",
            Some(BENS_NAME),
            ANNAS_NAME,
            to_a_third,
        ),
        (
            "anna beside ben, to a fork",
            Some(BENS_NAME),
            ANNAS_NAME,
            to_a_fork,
        ),
        (
            "carl beside ben, compacted",
            Some(BENS_NAME),
            "carl",
            compacted,
        ),
    ] {
        let machine =
            PluginMachine::with_anna_entered_beside_the_server_of(servers_member).unwrap();
        machine
            .its_server_says(&said_by_a_member_of(NETWORK_OF_THE_SESSION, name))
            .unwrap();

        let told = machine.a_subagent_joined_as(SESSION, name).unwrap();
        goes_on(&machine).unwrap();

        assert_eq!(told, "", "{chain}");
        assert_eq!(
            machine.record_of_the_session(SESSION),
            Some(format!("{name}\nnetwork-team\n")),
            "{chain}"
        );
        assert_eq!(
            machine.record_and_next_server_of(OTHER_SESSION).unwrap(),
            record_and_server_of(servers_member),
            "{chain}"
        );
    }
}

/// The record of a session that is the member of the team, or nobody, and the arguments of its next server.
fn record_and_server_of(member: Option<&str>) -> (Option<String>, String) {
    member.map_or_else(
        || (None, "mcp\n".to_owned()),
        |name| {
            (
                Some(format!("{name}\nnetwork-team\n")),
                format!("mcp --name {name}\n"),
            )
        },
    )
}

impl PluginMachine {
    /// A machine on which the session, kept as anna, was entered beside the server of another one, which is that member or nobody.
    fn with_anna_entered_beside_the_server_of(member: Option<&str>) -> io::Result<Self> {
        let machine = Self::new()?;
        machine.keeps_as_the_name_of(SESSION, "anna\nnetwork-team\n")?;
        if let Some(name) = member {
            machine.keeps_as_the_name_of(OTHER_SESSION, &format!("{name}\nnetwork-team\n"))?;
        }
        machine.arguments_of_the_server_of(OTHER_SESSION)?;
        machine.its_server_says(&member.map_or_else(
            || SAID_BY_A_WAITING_SERVER.to_owned(),
            |name| said_by_a_member_of(NETWORK_OF_THE_SESSION, name),
        ))?;
        machine.told_as_the_person_switches(OTHER_SESSION, (SESSION, "resume"))?;
        Ok(machine)
    }

    fn a_subagent_joined_as(&self, session: &str, name: &str) -> io::Result<String> {
        let join = fields_of_an_answered_join(
            &json!({"name": name}).to_string(),
            &json!({"joined": name}).to_string(),
        );
        self.told_on(
            session,
            (TOOL_SUCCEEDED, JOIN_TOOL),
            &format!("{FIELDS_OF_A_SUBAGENT},{join}"),
        )
    }

    fn record_and_next_server_of(&self, session: &str) -> io::Result<(Option<String>, String)> {
        Ok((
            self.record_of_the_session(session),
            self.arguments_of_the_server_of(session)?,
        ))
    }
}

/// A name that landed in the network that the person leads to, once its session was left, is that session's as it comes back with no session noted as left, and it is not asked to join there.
#[test]
fn the_server_says_as_whom_13_a_name_that_landed_late_elsewhere_is_kept_with_that_network() {
    let mut machine = PluginMachine::new().unwrap();
    machine
        .keeps_as_the_name_of(OTHER_SESSION, "anna\nnetwork-team\n")
        .unwrap();
    machine.persons_variables = vec![(Variable::Network.name(), "work".into())];
    machine.arguments_of_the_server_of(OTHER_SESSION).unwrap();
    machine.told_at_the_end_of(OTHER_SESSION, "resume").unwrap();
    machine
        .its_server_says(&said_by_a_member_of("work", ANNAS_NAME))
        .unwrap();
    machine.told_at_the_start_of(SESSION, "resume").unwrap();

    let told = machine
        .told_at_the_start_of(OTHER_SESSION, "resume")
        .unwrap();

    assert_eq!(told, "");
    assert_eq!(
        machine.record_of_the_session(OTHER_SESSION).as_deref(),
        Some("anna\nnetwork-work\n")
    );
}

/// However a session without a name comes beside a server that has joined under one that is not noted, with no session noted as left, it never becomes that member, and the session whose server it is does.
#[test]
fn the_server_says_as_whom_13_a_name_that_an_entry_hears_is_of_the_session_whose_server_it_is() {
    for noted in [None, Some(ANNAS_NAME)] {
        for source in ["resume", "fork", "clear"] {
            let machine = PluginMachine::new().unwrap();
            machine.arguments_of_the_server_of(OTHER_SESSION).unwrap();
            if let Some(name) = noted {
                machine.joined_as(OTHER_SESSION, name).unwrap();
            }
            machine
                .its_server_says(&said_by_a_member_of(NETWORK_OF_THE_SESSION, BENS_NAME))
                .unwrap();
            machine.told_at_the_start_of(SESSION, source).unwrap();

            let told = machine.told_at_the_start_of(SESSION, "compact").unwrap();

            assert_eq!(
                told,
                told_of_a_server_that_speaks_as(BENS_NAME),
                "{noted:?} {source}"
            );
            assert_eq!(
                [SESSION, OTHER_SESSION].map(|session| machine.record_of_the_session(session)),
                [None, Some("ben\nnetwork-team\n".to_owned())],
                "{noted:?} {source}"
            );
        }
    }
}

/// A `join` of a session without a name that its `/clear` is the first to hear is of the session that goes on.
#[test]
fn the_server_says_as_whom_13_a_cut_join_that_a_clear_hears_first_is_of_the_session_that_goes_on() {
    let machine = PluginMachine::new().unwrap();
    machine.arguments_of_the_server_of(OTHER_SESSION).unwrap();
    machine
        .told_as_the_person_switches(OTHER_SESSION, (SESSION, "resume"))
        .unwrap();
    machine.told_at_the_end_of(SESSION, "clear").unwrap();
    machine
        .its_server_says(&said_by_a_member_of(NETWORK_OF_THE_SESSION, BENS_NAME))
        .unwrap();

    machine
        .told_at_the_start_of(CLEARED_SESSION, "clear")
        .unwrap();

    assert_eq!(
        [CLEARED_SESSION, OTHER_SESSION].map(|session| machine.record_of_the_session(session)),
        [Some("ben\nnetwork-team\n".to_owned()), None]
    );
}

impl PluginMachine {
    /// Has a server of the session start, and be noted, each time that the server which is noted now is asked what it says, which is that it joined as ben; what the plugin notes of the new one.
    fn notes_a_new_server_of_the_session_as_it_asks(&self) -> io::Result<String> {
        let note = self.server_file_of(self.claude_code);
        let noted_now = fs::read_to_string(&note)?;
        self.arguments_of_the_server_of(SESSION)?;
        let new_note = fs::read_to_string(&note)?;
        fs::write(self.home().join("new-note"), &new_note)?;
        fs::write(&note, noted_now)?;
        install_program(
            &self.fixture,
            BRIDGE_PROGRAM,
            &format!(
                "#!/bin/sh\n[ \"$1\" != whose ] || {{ /bin/cat \"$HOME/new-note\" >'{}'; printf 'joined ben\\nattached yes\\n'; }}\n",
                note.display()
            ),
        )?;
        Ok(new_note)
    }
}

/// An entry that hears the name noted already writes nothing, so what a new server noted while the entry asked the one before it stands.
#[test]
fn the_server_says_as_whom_13_an_entry_leaves_the_note_of_a_server_that_started_as_it_asked() {
    let machine = PluginMachine::new().unwrap();
    machine.keeps_as_the_name_of(SESSION, "anna\n").unwrap();
    machine.arguments_of_the_server_of(OTHER_SESSION).unwrap();
    machine.joined_as(OTHER_SESSION, BENS_NAME).unwrap();
    let new_note = machine
        .notes_a_new_server_of_the_session_as_it_asks()
        .unwrap();

    machine.told_at_the_start_of(SESSION, "resume").unwrap();

    assert_eq!(
        fs::read_to_string(machine.server_file_of(machine.claude_code)).unwrap(),
        new_note
    );
    assert_eq!(
        machine.record_of_the_session(SESSION).as_deref(),
        Some("anna\n")
    );
}

/// What an entry writes of a name that it is the first to hear is of the one server that it asked, though another started meanwhile.
#[test]
fn the_server_says_as_whom_13_an_entry_writes_of_the_one_server_that_it_asked() {
    let machine = PluginMachine::new().unwrap();
    machine.keeps_as_the_name_of(SESSION, "anna\n").unwrap();
    machine.arguments_of_the_server_of(OTHER_SESSION).unwrap();
    let (_, process_asked) = machine.noted_server().unwrap();
    machine
        .notes_a_new_server_of_the_session_as_it_asks()
        .unwrap();

    machine.told_at_the_start_of(SESSION, "resume").unwrap();

    assert_eq!(
        machine.noted_server(),
        Some((BENS_NAME.to_owned(), process_asked))
    );
    assert_eq!(
        [SESSION, OTHER_SESSION].map(|session| machine.record_of_the_session(session)),
        [Some("anna\n".to_owned()), Some("ben\n".to_owned())]
    );
}

impl PluginMachine {
    /// The files the plugin keeps for one Claude Code each, and not for a session.
    fn files_of_claude_codes(&self) -> io::Result<Vec<PathBuf>> {
        let names = self.plugin_data().join("names");
        Ok(self
            .kept()?
            .into_iter()
            .map(|(path, _)| path)
            .filter(|path| path.is_file() && !path.starts_with(&names))
            .collect())
    }
}

#[test]
fn one_plugin_a_harness_18_what_is_kept_of_a_claude_code_is_forgotten_once_that_one_is_long_gone() {
    let mut machine = PluginMachine::new().unwrap();
    machine.joined_as(SESSION, "anna").unwrap();
    machine.claude_code = ClaudeCode::StartedApartWithTheSameId;
    machine.arguments_of_the_server_of(SESSION).unwrap();
    let of_running_ones = machine.files_of_claude_codes().unwrap();
    machine.claude_code = ClaudeCode::AnotherProcess;
    machine.arguments_of_the_server_of(SESSION).unwrap();
    machine.told_at_the_end_of(SESSION, "clear").unwrap();
    let long_ago = machine.files_of_claude_codes().unwrap();
    assert_eq!((of_running_ones.len(), long_ago.len()), (2, 4));
    machine.arguments_of_the_server_of(SESSION).unwrap();
    let mut remaining = machine.files_of_claude_codes().unwrap();
    assert_eq!(remaining.len(), 5);
    remaining.retain(|file| !long_ago.contains(file) || of_running_ones.contains(file));
    for file in long_ago {
        fs::File::open(file)
            .unwrap()
            .set_times(FileTimes::new().set_modified(UNIX_EPOCH))
            .unwrap();
    }
    machine.claude_code = ClaudeCode::ThisProcess;

    machine.arguments_of_the_server_of(FOURTH_SESSION).unwrap();

    assert_eq!(machine.files_of_claude_codes().unwrap(), remaining);
}

/// Names `--keeper`, `--name` and `--card` when asked for `help mcp`, knows no `show-network-mark`, as 0.7.1 does not, and writes each argument of any other start, ended by a zero byte, into a file in the home directory.
const ESTAFETTE_THAT_TAKES_A_CARD: &str = r#"#!/bin/sh
[ "$*" != show-network-mark ] || exit 2
[ "$*" != "help mcp" ] || exec printf '      --keeper <PATH>\n      --name <NAME>\n          unless `ESTAFETTE_KEY` hands the key\n      --card <PATH>\n'
printf '%s\0' "$@" >"$HOME/estafette-arguments"
"#;
const ANNAS_CARD_PATH: &str = "/work/anna.card.md";

impl PluginMachine {
    /// A machine whose `estafette` takes a card's path.
    fn with_a_program_that_takes_a_card() -> io::Result<Self> {
        let machine = Self::new()?;
        install_program(
            &machine.fixture,
            ESTAFETTE_PROGRAM,
            ESTAFETTE_THAT_TAKES_A_CARD,
        )?;
        Ok(machine)
    }

    /// Tells the plugin that the session joined under the name with the card at the path.
    fn joined_with_card(&self, session: &str, name: &str, card_path: &str) -> io::Result<String> {
        self.joined(
            session,
            &json!({"name": name, "card": card_path}).to_string(),
            &json!({"joined": name}).to_string(),
        )
    }

    /// The arguments, one by one, that the server of the session is started with.
    fn words_of_the_server_of(&self, session: &str) -> io::Result<Vec<String>> {
        Ok(self
            .arguments_of_the_server_of(session)?
            .split_terminator('\0')
            .map(str::to_owned)
            .collect())
    }
}

/// The arguments of a server that is started under the name and, where one is given, with the card.
fn server_words(name: &str, card_path: Option<&str>) -> Vec<String> {
    ["mcp", "--name", name]
        .into_iter()
        .chain(card_path.into_iter().flat_map(|path| ["--card", path]))
        .map(str::to_owned)
        .collect()
}

/// A card linked by one `join` is given to the server of the resumed session.
#[test]
fn a_member_shows_a_card_1_a_resumed_session_has_its_server_started_with_the_card_it_joined_with() {
    let machine = PluginMachine::with_a_program_that_takes_a_card().unwrap();

    machine
        .joined_with_card(SESSION, "anna", ANNAS_CARD_PATH)
        .unwrap();

    assert_eq!(
        machine.words_of_the_server_of(SESSION).unwrap(),
        server_words("anna", Some(ANNAS_CARD_PATH))
    );
}

/// Names `--name` and `--cards-dir` when asked for `help mcp` and no `--card`, and writes each argument of a start, ended by a zero byte, into a file in the home directory.
const ESTAFETTE_THAT_TAKES_NO_CARD: &str = r#"#!/bin/sh
[ "$*" != "help mcp" ] || exec printf '      --cards-dir <CARDS_DIR>\n      --name <NAME>\n          unless `ESTAFETTE_KEY` hands the key\n'
printf '%s\0' "$@" >"$HOME/estafette-arguments"
"#;

/// A name and a card stay kept beside a program whose help names `--cards-dir` and no `--card`, which is not started, and are given to a newer one.
#[test]
fn a_member_shows_a_card_1_what_is_kept_outlasts_a_program_without_the_card_option() {
    let machine = PluginMachine::with_a_program_that_takes_a_card().unwrap();
    machine
        .joined_with_card(SESSION, "anna", ANNAS_CARD_PATH)
        .unwrap();
    install_program(
        &machine.fixture,
        ESTAFETTE_PROGRAM,
        ESTAFETTE_THAT_TAKES_NO_CARD,
    )
    .unwrap();
    let beside_the_older_program = machine.why_no_server_starts_for(SESSION).unwrap();
    install_program(
        &machine.fixture,
        ESTAFETTE_PROGRAM,
        ESTAFETTE_THAT_TAKES_A_CARD,
    )
    .unwrap();

    assert_eq!(
        beside_the_older_program.as_deref(),
        Some(AN_OLDER_PROGRAM_IS_TOLD_OF)
    );
    assert_eq!(
        machine.words_of_the_server_of(SESSION).unwrap(),
        server_words("anna", Some(ANNAS_CARD_PATH))
    );
}

/// Paths that hold what a file's name can hold and a shell, a JSON text or a line-wise reader could take for something else.
const CARD_PATHS_HARD_TO_HAND_ON: [&str; 6] = [
    "/work/my cards/anna's \"own\".card.md",
    "/work/two\nlines\r\n\tand a tab.card.md",
    "/work/back\\slash\\n \\\" \\u0041 /slash.card.md",
    "/work/$(touch run)`touch run`;touch run|$HOME %s *?[a].card.md",
    "/work/\u{1}\u{8}\u{c}\u{1b}\u{1f}\u{7f} é ü 名 \u{2028}.card.md",
    "/work/a link to anna.card.md whose name ends in a line end\n\n",
];

/// A kept path reaches the server as one argument, unchanged and unexecuted.
#[test]
fn a_member_shows_a_card_1_a_card_path_of_any_characters_reaches_the_server_byte_for_byte() {
    for path in CARD_PATHS_HARD_TO_HAND_ON {
        let machine = PluginMachine::with_a_program_that_takes_a_card().unwrap();

        machine.joined_with_card(SESSION, "anna", path).unwrap();

        assert_eq!(
            machine.words_of_the_server_of(SESSION).unwrap(),
            server_words("anna", Some(path)),
            "{path:?}"
        );
        assert_eq!(
            machine.files_in_the_working_directory().unwrap(),
            Vec::<OsString>::new(),
            "a command of {path:?} ran"
        );
    }
}

const ANNAS_NEWER_CARD_PATH: &str = "/work/anna-anew.card.md";
/// The answer of a `join` whose card's file the server refused.
const CARD_REFUSED: &str = r#"{"code":"card_refused","message":"The card /work/.env cannot be read. Nothing was joined."}"#;

/// A kept path outlasts a `join` without a card and a refused one, and yields to a newer card.
#[test]
fn a_member_shows_a_card_1_a_kept_card_is_replaced_by_a_newer_one_alone() {
    let machine = PluginMachine::with_a_program_that_takes_a_card().unwrap();
    machine
        .joined_with_card(SESSION, "anna", ANNAS_CARD_PATH)
        .unwrap();

    machine.joined_as(SESSION, "anna").unwrap();
    assert_eq!(
        machine.words_of_the_server_of(SESSION).unwrap(),
        server_words("anna", Some(ANNAS_CARD_PATH)),
        "a join without a card"
    );

    machine
        .joined(
            SESSION,
            &json!({"name": "anna", "card": "/work/.env"}).to_string(),
            CARD_REFUSED,
        )
        .unwrap();
    assert_eq!(
        machine.words_of_the_server_of(SESSION).unwrap(),
        server_words("anna", Some(ANNAS_CARD_PATH)),
        "a refused join"
    );

    machine
        .joined_with_card(SESSION, "anna", ANNAS_NEWER_CARD_PATH)
        .unwrap();
    assert_eq!(
        machine.words_of_the_server_of(SESSION).unwrap(),
        server_words("anna", Some(ANNAS_NEWER_CARD_PATH)),
        "a join with another card"
    );
}

/// A session new to a member gets that member's card at its next start.
#[test]
fn a_member_shows_a_card_3_a_kept_card_belongs_to_the_member_and_not_to_a_session() {
    let machine = PluginMachine::with_a_program_that_takes_a_card().unwrap();
    machine
        .joined_with_card(SESSION, "anna", ANNAS_CARD_PATH)
        .unwrap();
    machine.arguments_of_the_server_of(OTHER_SESSION).unwrap();

    machine.joined_as(OTHER_SESSION, "anna").unwrap();

    assert_eq!(
        machine.words_of_the_server_of(OTHER_SESSION).unwrap(),
        server_words("anna", Some(ANNAS_CARD_PATH))
    );
}

/// A `join` under another name carries no card over from the older one.
#[test]
fn a_member_shows_a_card_3_a_session_that_takes_another_name_leaves_the_older_card_with_the_older_name()
 {
    let machine = PluginMachine::with_a_program_that_takes_a_card().unwrap();
    machine
        .joined_with_card(SESSION, "anna", ANNAS_CARD_PATH)
        .unwrap();
    machine.arguments_of_the_server_of(OTHER_SESSION).unwrap();

    machine.joined_as(SESSION, "ben").unwrap();

    assert_eq!(
        machine.words_of_the_server_of(SESSION).unwrap(),
        server_words("ben", None)
    );
    machine.joined_as(OTHER_SESSION, "anna").unwrap();
    assert_eq!(
        machine.words_of_the_server_of(OTHER_SESSION).unwrap(),
        server_words("anna", Some(ANNAS_CARD_PATH)),
        "the older name keeps its path"
    );
}

/// A card follows the name over a `/clear` and not into a fork.
#[test]
fn a_member_shows_a_card_1_a_cleared_session_keeps_the_card_and_a_forked_one_gets_none() {
    let machine = PluginMachine::with_a_program_that_takes_a_card().unwrap();
    machine
        .joined_with_card(SESSION, "anna", ANNAS_CARD_PATH)
        .unwrap();

    machine
        .switched((SESSION, "clear"), (CLEARED_SESSION, "clear"))
        .unwrap();
    machine
        .told_at_the_start_of(FOURTH_SESSION, "fork")
        .unwrap();

    assert_eq!(
        machine.words_of_the_server_of(CLEARED_SESSION).unwrap(),
        server_words("anna", Some(ANNAS_CARD_PATH))
    );
    assert_eq!(
        machine.words_of_the_server_of(FOURTH_SESSION).unwrap(),
        ["mcp"]
    );
}

const INVITATION_VARIABLE: &str = Variable::Invitation.name();

const AN_INVITATION: &str = "estafette-invitation-1:qzjxvkwqzh";

/// What tells the networks of one machine apart: the variable unset, and set to each of two invitations.
const NETWORKS: [Option<&str>; 3] = [
    None,
    Some(AN_INVITATION),
    Some("estafette-invitation-1:pxgyqmzkvj"),
];

impl PluginMachine {
    /// Claude Code is started from here on with the invitation in its environment, or with none.
    fn in_the_network(&mut self, invitation: Option<&str>) {
        self.persons_variables = invitation
            .map(|invitation| (INVITATION_VARIABLE, invitation.into()))
            .into_iter()
            .collect();
    }
}

/// A card is given where it was linked: under the same invitation, or under none where there was none; a name joined by an invitation goes under no other.
#[test]
fn a_member_shows_a_card_3_a_kept_card_is_given_in_the_network_it_was_linked_in_and_in_no_other() {
    for linked_in in NETWORKS {
        let mut machine = PluginMachine::with_a_program_that_takes_a_card().unwrap();
        machine.in_the_network(linked_in);
        machine
            .joined_with_card(SESSION, "anna", ANNAS_CARD_PATH)
            .unwrap();

        for served_in in NETWORKS {
            machine.in_the_network(served_in);
            let words = if served_in == linked_in {
                server_words("anna", Some(ANNAS_CARD_PATH))
            } else if linked_in.is_none() {
                server_words("anna", None)
            } else {
                vec!["mcp".to_owned()]
            };
            assert_eq!(
                machine.words_of_the_server_of(SESSION).unwrap(),
                words,
                "linked in {linked_in:?}, served in {served_in:?}"
            );
        }
    }
}

/// A session is told of a kept card in the network it was linked in, and in no other.
#[test]
fn a_member_shows_a_card_3_a_session_is_told_of_a_kept_card_in_the_network_it_was_linked_in_alone()
{
    for linked_in in NETWORKS {
        for joined_in in NETWORKS {
            let mut machine = PluginMachine::with_a_program_that_takes_a_card().unwrap();
            let annas = machine.standing_card(ANNAS_CARD_PATH).unwrap();
            machine.in_the_network(linked_in);
            machine.joined_with_card(SESSION, "anna", &annas).unwrap();
            machine.in_the_network(joined_in);
            machine.arguments_of_the_server_of(OTHER_SESSION).unwrap();

            let told = machine.joined_as(OTHER_SESSION, "anna").unwrap();

            let expected = if joined_in == linked_in {
                beside_a_join_whose_card_is_not_shown(&annas)
            } else {
                beside_an_answered_join(&SHOWN_AND_ANSWERED)
            };
            assert_eq!(
                told, expected,
                "linked in {linked_in:?}, joined in {joined_in:?}"
            );
        }
    }
}

/// The server reads its invitation without the blanks around it, and a blank variable as unset.
#[test]
fn a_member_shows_a_card_3_blanks_around_an_invitation_make_no_other_network() {
    const PADDED: &str = "  estafette-invitation-1:qzjxvkwqzh\n";
    for (linked_in, served_in) in [(NETWORKS[1], Some(PADDED)), (NETWORKS[0], Some(" \n"))] {
        let mut machine = PluginMachine::with_a_program_that_takes_a_card().unwrap();
        machine.in_the_network(linked_in);
        machine
            .joined_with_card(SESSION, "anna", ANNAS_CARD_PATH)
            .unwrap();
        machine.in_the_network(served_in);

        assert_eq!(
            machine.words_of_the_server_of(SESSION).unwrap(),
            server_words("anna", Some(ANNAS_CARD_PATH)),
            "served in {served_in:?}"
        );
    }
}

/// The length of a piece of an invitation that is looked for, too long to stand by chance in a digest, a path, or a name.
const PIECE_OF_AN_INVITATION_LETTERS: usize = 4;

/// Every piece of the invitation's own part, the one behind its prefix, which is all of it that is secret.
fn pieces_of(invitation: &str) -> BTreeSet<&str> {
    let own = invitation
        .split_once(':')
        .map_or(invitation, |(_, own)| own);
    own.as_bytes()
        .windows(PIECE_OF_AN_INVITATION_LETTERS)
        .filter_map(|piece| std::str::from_utf8(piece).ok())
        .collect()
}

/// Every name under the directory, and every file there, that has a piece of the invitation in it.
fn places_holding_a_piece_of(invitation: &str, directory: &Path) -> io::Result<Vec<String>> {
    let pieces = pieces_of(invitation);
    let has_a_piece = |text: &str| pieces.iter().any(|piece| text.contains(piece));
    let mut found = Vec::new();
    let mut unread = vec![directory.to_path_buf()];
    while let Some(read) = unread.pop() {
        for entry in fs::read_dir(&read)? {
            let entry = entry?;
            let path = entry.path();
            let kind = entry.file_type()?;
            if has_a_piece(&entry.file_name().to_string_lossy()) {
                found.push(format!("the name of {}", path.display()));
            }
            if kind.is_file() && has_a_piece(&String::from_utf8_lossy(&fs::read(&path)?)) {
                found.push(format!("what {} holds", path.display()));
            }
            if kind.is_dir() {
                unread.push(path);
            }
        }
    }
    Ok(found)
}

/// Nothing the plugin keeps names or holds an invitation or a part of it.
#[test]
fn a_member_shows_a_card_3_no_file_the_plugin_keeps_names_or_holds_a_part_of_an_invitation() {
    let mut machine = PluginMachine::with_a_program_that_takes_a_card().unwrap();
    let annas = machine.standing_card(ANNAS_CARD_PATH).unwrap();
    machine.in_the_network(NETWORKS[1]);
    machine.joined_with_card(SESSION, "anna", &annas).unwrap();
    machine.arguments_of_the_server_of(OTHER_SESSION).unwrap();
    machine.joined_as(OTHER_SESSION, "anna").unwrap();

    assert_eq!(
        places_holding_a_piece_of(NETWORKS[1].unwrap(), &machine.fixture.root).unwrap(),
        Vec::<String>::new()
    );
}

/// Where the stand-ins of the programs write what they and the processes beside them were given.
const TOLD_BY_THE_PROGRAMS_FILE: &str = "told-by-the-programs";
/// Writes what it was given, and what every process of its own parent was, as the process table has it while it runs.
const TELLS_WHAT_IT_AND_THOSE_BESIDE_IT_WERE_GIVEN: &str = r#"#!/bin/sh
{
  printf '%s %s\n' "${0##*/}" "$*"
  /bin/ps axww -o ppid=,args= | /usr/bin/grep "^ *$PPID "
} >>"$HOME/told-by-the-programs"
"#;
const RUNS_THE_SYSTEMS_PROGRAM: &str = r#"program=$(PATH=/usr/bin:/bin:/usr/sbin:/sbin command -v "${0##*/}") && exec "$program" "$@"
"#;
/// The programs of the script that a machine of these tests has stand-ins of its own for.
const PROGRAMS_A_MACHINE_STANDS_IN_FOR: [&str; 4] = [
    ESTAFETTE_PROGRAM,
    BRIDGE_PROGRAM,
    BOOT_MARK_PROGRAM,
    PROCESS_LIST_PROGRAM,
];
/// More of an invitation than a pipe holds, so that whoever writes it into one stays until it is read.
const REPEATS_OF_AN_INVITATION_LONGER_THAN_A_PIPE: usize = 10_000;

/// The programs that the script starts as the system has them, of those that make a digest the one given.
fn system_programs_of_the_plugin_script(digest: &str) -> impl Iterator<Item = &'static str> {
    programs_of_the_plugin_script_beside(digest)
        .filter(|program| !PROGRAMS_A_MACHINE_STANDS_IN_FOR.contains(program))
}

impl PluginMachine {
    /// Puts before each program the script calls, one that makes a digest among them, one that tells what it was given and then runs it.
    fn with_programs_that_tell_what_they_were_given(&self, digest: &str) -> io::Result<()> {
        let running = [
            TELLS_WHAT_IT_AND_THOSE_BESIDE_IT_WERE_GIVEN,
            RUNS_THE_SYSTEMS_PROGRAM,
        ]
        .concat();
        for program in system_programs_of_the_plugin_script(digest) {
            install_program(&self.fixture, program, &running)?;
        }
        for (program, stand_in) in [
            (BOOT_MARK_PROGRAM, ClaudeCode::TELL_THE_BOOT_MARK),
            (PROCESS_LIST_PROGRAM, ClaudeCode::TELL_THE_START_TO_PS),
        ] {
            let answering =
                stand_in.replace("#!/bin/sh\n", TELLS_WHAT_IT_AND_THOSE_BESIDE_IT_WERE_GIVEN);
            install_program(&self.fixture, program, &answering)?;
        }
        Ok(())
    }
}

/// No program the script starts is given an invitation, a handed key or a part of either, on its command line or on one beside it.
#[test]
fn a_member_shows_a_card_3_no_program_the_script_starts_is_given_a_part_of_an_invitation_or_of_a_handed_key()
 {
    let key = "ygpmtnsrlu".repeat(REPEATS_OF_AN_INVITATION_LONGER_THAN_A_PIPE);
    let invitation = format!(
        "estafette-invitation-1:{}",
        "qzjxvkwqzh".repeat(REPEATS_OF_AN_INVITATION_LONGER_THAN_A_PIPE)
    );
    for digest in PROGRAMS_THAT_MAKE_A_DIGEST {
        let mut machine = PluginMachine::with_a_program_that_takes_a_card().unwrap();
        machine
            .with_programs_that_tell_what_they_were_given(digest)
            .unwrap();
        let annas = machine.standing_card(ANNAS_CARD_PATH).unwrap();
        machine.in_the_network(Some(invitation.as_str()));
        machine
            .persons_variables
            .push((Variable::MemberKey.name(), key.as_str().into()));

        machine.joined_with_card(SESSION, "anna", &annas).unwrap();
        machine.arguments_of_the_server_of(SESSION).unwrap();
        machine.arguments_of_the_server_of(OTHER_SESSION).unwrap();
        machine.joined_as(OTHER_SESSION, "anna").unwrap();
        machine
            .switched((SESSION, "clear"), (CLEARED_SESSION, "clear"))
            .unwrap();
        machine.told_at_the_start_of(SESSION, "compact").unwrap();
        machine.told_at_the_start_of(SESSION, "resume").unwrap();
        machine.told_at_the_start_of(SESSION, NEW_SESSION).unwrap();
        arguments_of_the_started_bridge(&machine.fixture).unwrap();

        let told = fs::read_to_string(
            machine
                .fixture
                .root
                .join(common::HOME_DIRECTORY)
                .join(TOLD_BY_THE_PROGRAMS_FILE),
        )
        .unwrap();
        assert!(
            told.contains("/tr -d [:space:]"),
            "the process table was not read"
        );
        let digest_is_seen = digest == PROGRAMS_THAT_MAKE_A_DIGEST[0] || cfg!(target_os = "macos");
        for program in system_programs_of_the_plugin_script(digest)
            .filter(|program| digest_is_seen || *program != digest)
        {
            assert!(
                told.lines()
                    .any(|line| line.starts_with(&format!("{program} "))),
                "{program} told nothing"
            );
        }
        for secret in [&invitation, &key] {
            assert_eq!(
                places_holding_a_piece_of(secret, &machine.fixture.root).unwrap(),
                Vec::<String>::new()
            );
        }
    }
}

/// Where no digest of an invitation can be made, its card is kept nowhere that another network reads.
#[test]
fn a_member_shows_a_card_3_without_a_digest_of_the_invitation_no_member_is_kept() {
    let mut machine = PluginMachine::with_a_program_that_takes_a_card().unwrap();
    install_program(&machine.fixture, "sha256sum", "#!/bin/sh\nexit 1\n").unwrap();
    machine.in_the_network(NETWORKS[1]);
    machine
        .joined_with_card(SESSION, "anna", ANNAS_CARD_PATH)
        .unwrap();

    for served_in in NETWORKS {
        machine.in_the_network(served_in);
        assert_eq!(
            machine.words_of_the_server_of(SESSION).unwrap(),
            ["mcp"],
            "served in {served_in:?}"
        );
    }
}

/// The SHA-256 of `AN_INVITATION`, as another program than the plugin's made it.
const DIGEST_OF_AN_INVITATION: &str =
    "8e8b90d0e8214e1ec38d03a3c67264497e2557155423bed5ac76da3c0121a05d";

/// The SHA-256 of `member_key()`, as another program than the plugin's made it.
const DIGEST_OF_THE_MEMBER_KEY: &str =
    "720bf44f62e34517dff20b95f60de02a1f1ae3cee864b490053c93f2abc5fb49";

/// Point 1 of "A key is handed in" beside decision 1 of "A member shows a card": the real answer to a session that has a handed key and links a card brings its next server up with that key, its name and the card, which is kept by the SHA-256 of the invitation and of the key.
#[test]
fn a_key_is_handed_in_point_1_a_session_handed_its_key_comes_back_with_the_card_it_linked_kept_by_the_digests_of_its_invitation_and_key()
 {
    let mut fixture = Fixture::new().unwrap();
    fixture
        .type_to_the_keeper(&["network", "create", NETWORK])
        .unwrap();
    fixture.variables = vec![(Variable::MemberKey.name(), member_key().into())];
    let mut member = fixture.spawn_claimed_member(CARD).unwrap();
    let mut machine = PluginMachine::new().unwrap();
    let card = machine.standing_card(ANNAS_CARD_PATH).unwrap();
    let asked = json!({"name": CARD, "card": card});
    let linked = member.call("join", &asked).unwrap();
    machine.persons_variables = vec![
        (Variable::MemberKey.name(), member_key().into()),
        (INVITATION_VARIABLE, AN_INVITATION.into()),
    ];
    tell_the_stand_ins_of_the_key(&machine.fixture, &member_key()).unwrap();
    let does_nothing = system_program(A_PROGRAM_THAT_DOES_NOTHING).unwrap();
    install_stand_in(&machine.fixture, ESTAFETTE_PROGRAM, &does_nothing).unwrap();

    machine
        .joined(SESSION, &asked.to_string(), &linked.to_string())
        .unwrap();
    machine.all_arguments_of_the_server_of(SESSION).unwrap();

    let before_and_after_the_join = [String::new(), format!(" --name {CARD} --card {card}")];
    assert_eq!(
        lines_taken_from(&machine.fixture, PROGRAMS_GIVEN_THE_KEY_NOTE).unwrap(),
        before_and_after_the_join.map(|kept| format!(
            "estafette mcp --keeper {}{kept}: same",
            machine.keeper().display()
        )),
        "{linked}"
    );
    let kept = machine
        .plugin_data()
        .join("card-paths-of-networks")
        .join(format!(
            "invitation-{DIGEST_OF_AN_INVITATION}-key-{DIGEST_OF_THE_MEMBER_KEY}"
        ))
        .join(CARD);
    assert_eq!(fs::read_to_string(kept).unwrap(), format!("{card}\n"));
}

/// A path that a trial build kept by the name alone is read by nothing.
#[test]
fn a_member_shows_a_card_3_a_path_kept_by_the_name_alone_is_not_read() {
    let machine = PluginMachine::with_a_program_that_takes_a_card().unwrap();
    let kept_by_the_name_alone = machine.plugin_data().join("card-paths");
    fs::create_dir_all(&kept_by_the_name_alone).unwrap();
    let annas = machine.standing_card(ANNAS_CARD_PATH).unwrap();
    fs::write(kept_by_the_name_alone.join("anna"), annas).unwrap();

    let told = machine.joined_as(SESSION, "anna").unwrap();

    assert_eq!(told, beside_an_answered_join(&SHOWN_AND_ANSWERED));
    assert_eq!(
        machine.words_of_the_server_of(SESSION).unwrap(),
        server_words("anna", None)
    );
}

/// What a session is told whose member has a card that the running server was not given.
fn told_that_the_card_is_not_shown(path: &str) -> String {
    format!("Your card {path} is not shown yet; call `join` again with `card` to show it.")
}

impl PluginMachine {
    /// Writes a card's file at the path beneath the machine's root and gives where it stands.
    fn standing_card(&self, path: &str) -> io::Result<String> {
        let file = format!("{}{path}", self.fixture.root.display());
        if let Some(directory) = Path::new(&file).parent() {
            fs::create_dir_all(directory)?;
        }
        fs::write(&file, "anna")?;
        Ok(file)
    }

    /// A machine on which anna has linked a card that stands at the path, which it gives, and the server of the other session was started without a name.
    fn with_annas_card_kept_and_another_session_started(path: &str) -> io::Result<(Self, String)> {
        let machine = Self::with_a_program_that_takes_a_card()?;
        let annas = machine.standing_card(path)?;
        machine.joined_with_card(SESSION, "anna", &annas)?;
        machine.arguments_of_the_server_of(OTHER_SESSION)?;
        Ok((machine, annas))
    }
}

/// An answered `join` says that the kept card is not shown where the server was not given it.
#[test]
fn a_member_shows_a_card_1_a_session_whose_server_lacks_the_kept_card_is_told_so_beside_its_join() {
    let (machine, annas) =
        PluginMachine::with_annas_card_kept_and_another_session_started(ANNAS_CARD_PATH).unwrap();

    let told = machine.joined_as(OTHER_SESSION, "anna").unwrap();

    assert_eq!(
        told,
        beside_an_answered_join(&[
            TOLD_THAT_MESSAGES_APPEAR,
            TOLD_HOW_TO_ANSWER,
            &told_that_the_card_is_not_shown(&annas),
        ])
    );
}

/// An answered `join` says that the kept card is not shown to a session with a handed key too, where the server was not given it.
#[test]
fn a_member_shows_a_card_1_a_session_with_a_handed_key_is_told_that_its_kept_card_is_not_shown() {
    let mut machine = PluginMachine::with_a_program_that_takes_a_card().unwrap();
    machine.hands_the_key(Some(SECRET_DIGITS));
    machine.claude_code = ClaudeCode::AnotherProcess;
    let annas = machine.standing_card(ANNAS_CARD_PATH).unwrap();
    machine.joined_with_card(SESSION, "anna", &annas).unwrap();
    machine.claude_code = ClaudeCode::ThisProcess;
    machine.arguments_of_the_server_of(OTHER_SESSION).unwrap();

    assert_eq!(
        machine.joined_as(OTHER_SESSION, "anna").unwrap(),
        beside_a_join_whose_card_is_not_shown(&annas)
    );
}

/// A second `join` of one session says nothing more of the card.
#[test]
fn a_member_shows_a_card_1_a_session_is_told_once_that_its_card_is_not_shown() {
    let (machine, annas) =
        PluginMachine::with_annas_card_kept_and_another_session_started(ANNAS_CARD_PATH).unwrap();
    machine.joined_as(OTHER_SESSION, "anna").unwrap();

    let told = machine.joined_as(OTHER_SESSION, "anna").unwrap();
    machine.arguments_of_the_server_of(FOURTH_SESSION).unwrap();
    let another_session = machine.joined_as(FOURTH_SESSION, "anna").unwrap();

    assert_eq!(told, beside_an_answered_join(&SHOWN_AND_ANSWERED));
    assert_eq!(
        another_session,
        beside_a_join_whose_card_is_not_shown(&annas)
    );
}

/// A card taken back is not asked for, and one that stands again is.
#[test]
fn a_member_shows_a_card_3_a_kept_card_whose_file_is_gone_is_not_asked_for() {
    let (machine, annas) =
        PluginMachine::with_annas_card_kept_and_another_session_started(ANNAS_CARD_PATH).unwrap();
    fs::remove_file(&annas).unwrap();
    let while_it_is_gone = machine.joined_as(OTHER_SESSION, "anna").unwrap();
    machine.standing_card(ANNAS_CARD_PATH).unwrap();

    let once_it_stands_again = machine.joined_as(OTHER_SESSION, "anna").unwrap();

    assert_eq!(
        [while_it_is_gone, once_it_stands_again],
        [
            beside_an_answered_join(&SHOWN_AND_ANSWERED),
            beside_a_join_whose_card_is_not_shown(&annas)
        ]
    );
}

/// The hook answers valid JSON whose text holds the path as it was given.
#[test]
fn a_member_shows_a_card_1_the_path_told_beside_a_join_reads_as_the_path_that_was_given() {
    for path in CARD_PATHS_HARD_TO_HAND_ON {
        let (machine, annas) =
            PluginMachine::with_annas_card_kept_and_another_session_started(path).unwrap();

        let told = machine.joined_as(OTHER_SESSION, "anna").unwrap();

        let told: Value =
            serde_json::from_str(&told).unwrap_or_else(|fault| panic!("{fault}: {told:?}"));
        assert_eq!(
            told.pointer("/hookSpecificOutput/additionalContext"),
            Some(&json!(format!(
                "{TOLD_THAT_MESSAGES_APPEAR} {TOLD_HOW_TO_ANSWER} {}",
                told_that_the_card_is_not_shown(&annas)
            ))),
            "{path:?}"
        );
        assert_eq!(
            machine.files_in_the_working_directory().unwrap(),
            Vec::<OsString>::new(),
            "a command of {path:?} ran"
        );
    }
}

/// A server that was given the card, at a `join` or at its start, brings no word of it.
#[test]
fn a_member_shows_a_card_1_a_session_whose_server_has_the_card_is_not_told_that_it_is_not_shown() {
    let machine = PluginMachine::with_a_program_that_takes_a_card().unwrap();
    let annas = machine.standing_card(ANNAS_CARD_PATH).unwrap();
    let giving_it = machine.joined_with_card(SESSION, "anna", &annas).unwrap();
    let given_at_a_join = machine.joined_as(SESSION, "anna").unwrap();
    machine.arguments_of_the_server_of(SESSION).unwrap();
    let given_at_the_start = machine.joined_as(SESSION, "anna").unwrap();

    machine
        .switched((SESSION, "clear"), (CLEARED_SESSION, "clear"))
        .unwrap();
    let kept_over_a_clear = machine.joined_as(CLEARED_SESSION, "anna").unwrap();

    assert_eq!(
        [
            giving_it,
            given_at_a_join,
            given_at_the_start,
            kept_over_a_clear
        ],
        std::array::from_fn(|_| beside_an_answered_join(&SHOWN_AND_ANSWERED))
    );
}

/// A program without `--card` is an older one, and each start says so.
#[test]
fn a_member_shows_a_card_1_a_program_without_the_card_option_is_told_of_as_one_older_than_the_plugin()
 {
    let mut machine = PluginMachine::with_a_program_that_takes_a_card().unwrap();
    machine.claude_code = ClaudeCode::AnotherProcess;
    machine.joined_as(SESSION, "anna").unwrap();
    machine.claude_code = ClaudeCode::ThisProcess;
    install_program(
        &machine.fixture,
        ESTAFETTE_PROGRAM,
        ESTAFETTE_THAT_TAKES_NO_CARD,
    )
    .unwrap();

    let at_each_start = [NEW_SESSION, "resume", "fork"]
        .map(|source| machine.told_at_the_start_of(OTHER_SESSION, source).unwrap());

    assert_eq!(at_each_start, [AN_OLDER_PROGRAM_IS_TOLD_OF; 3]);
}

/// Without a messaging socket an answered `join` says that the kept card is not shown too.
#[test]
fn a_member_shows_a_card_1_a_session_without_a_messaging_socket_is_told_that_its_card_is_not_shown()
{
    let (mut machine, annas) =
        PluginMachine::with_annas_card_kept_and_another_session_started(ANNAS_CARD_PATH).unwrap();
    machine.has_a_messaging_socket = false;

    let told = machine.joined_as(OTHER_SESSION, "anna").unwrap();

    assert_eq!(
        told,
        beside_an_answered_join(&[
            TOLD_WHY_NONE_APPEARS,
            TOLD_HOW_TO_ANSWER_WHAT_INBOX_GIVES,
            &told_that_the_card_is_not_shown(&annas),
        ])
    );
}

/// Beside another session's server an answered `join` says nothing of the card.
#[test]
fn a_member_shows_a_card_1_a_session_beside_anothers_server_is_told_nothing_of_its_card() {
    let (machine, _) =
        PluginMachine::with_annas_card_kept_and_another_session_started(ANNAS_CARD_PATH).unwrap();
    machine.joined_as(OTHER_SESSION, "ben").unwrap();
    machine.arguments_of_the_server_of(FOURTH_SESSION).unwrap();
    machine.joined_as(FOURTH_SESSION, "anna").unwrap();
    machine
        .told_as_the_person_switches(FOURTH_SESSION, (OTHER_SESSION, "resume"))
        .unwrap();

    let told = machine.joined_as(OTHER_SESSION, "anna").unwrap();

    assert_eq!(
        told,
        beside_an_answered_join(&[told_of_a_server_that_speaks_as("anna").trim_end()])
    );
}

/// What is kept of a session that was told goes with its long deleted transcript.
#[test]
fn a_member_shows_a_card_1_that_a_session_was_told_is_forgotten_once_claude_code_has_long_deleted_it()
 {
    let (machine, _) =
        PluginMachine::with_annas_card_kept_and_another_session_started(ANNAS_CARD_PATH).unwrap();
    machine.joined_as(OTHER_SESSION, "anna").unwrap();
    let record = machine
        .plugin_data()
        .join("sessions-told-of-a-card")
        .join(OTHER_SESSION);
    fs::File::open(&record)
        .unwrap()
        .set_times(FileTimes::new().set_modified(UNIX_EPOCH))
        .unwrap();
    machine.write_transcript_of(SESSION).unwrap();

    machine.joined_as(SESSION, "anna").unwrap();

    assert!(!record.exists(), "{}", record.display());
}

/// Holds the words by which an answered `join` was once known and by which the script reads the name of a renamed member.
const CARD_PATH_OF_THE_WORDS_LOOKED_FOR: &str =
    "/work/join again as eve \"joined\": \"note\":\"another eve.card.md";

/// Words in a refusal or a note are no answer, and name nobody.
#[test]
fn a_member_shows_a_card_1_a_join_counts_as_answered_by_its_field_joined_alone() {
    let machine = PluginMachine::with_a_program_that_takes_a_card().unwrap();
    let asked = json!({"name": "anna", "card": CARD_PATH_OF_THE_WORDS_LOOKED_FOR}).to_string();
    let words = format!("The card {CARD_PATH_OF_THE_WORDS_LOOKED_FOR} cannot be read.");

    let told = machine
        .joined(
            SESSION,
            &asked,
            &json!({"code": "card_refused", "message": words}).to_string(),
        )
        .unwrap();
    assert_eq!(told, "", "a refusal");
    assert_eq!(
        machine.words_of_the_server_of(SESSION).unwrap(),
        ["mcp"],
        "a refusal"
    );

    machine
        .joined(
            SESSION,
            &asked,
            &json!({"joined": "anna", "note": words}).to_string(),
        )
        .unwrap();
    assert_eq!(
        machine.words_of_the_server_of(SESSION).unwrap(),
        server_words("anna", Some(CARD_PATH_OF_THE_WORDS_LOOKED_FOR)),
        "an answer whose note holds the words"
    );
}

const BENS_CARD_PATH: &str = "/work/ben.card.md";

impl PluginMachine {
    /// A machine on which anna and ben have linked cards in another Claude Code, and this one's server was started with anna's.
    fn with_a_server_given_annas_card() -> io::Result<Self> {
        let mut machine = Self::with_a_program_that_takes_a_card()?;
        let annas = machine.standing_card(ANNAS_CARD_PATH)?;
        let bens = machine.standing_card(BENS_CARD_PATH)?;
        machine.claude_code = ClaudeCode::AnotherProcess;
        machine.joined_with_card(SESSION, "anna", &annas)?;
        machine.joined_with_card(OTHER_SESSION, "ben", &bens)?;
        machine.claude_code = ClaudeCode::ThisProcess;
        machine.arguments_of_the_server_of(SESSION)?;
        Ok(machine)
    }
}

/// What an answered `join` tells where messages appear and the kept card at the path is not shown.
fn beside_a_join_whose_card_is_not_shown(card_path: &str) -> String {
    beside_an_answered_join(&[
        TOLD_THAT_MESSAGES_APPEAR,
        TOLD_HOW_TO_ANSWER,
        &told_that_the_card_is_not_shown(card_path),
    ])
}

/// A server that was given one member's card path is silent about that member and path alone.
#[test]
fn a_member_shows_a_card_1_a_server_given_a_card_is_silent_of_that_member_and_path_alone() {
    let annas = PluginMachine::with_a_server_given_annas_card().unwrap();
    assert_eq!(
        annas.joined_as(SESSION, "anna").unwrap(),
        beside_an_answered_join(&SHOWN_AND_ANSWERED),
        "anna joins"
    );

    let bens = PluginMachine::with_a_server_given_annas_card().unwrap();
    assert_eq!(
        bens.joined_as(SESSION, "ben").unwrap(),
        beside_a_join_whose_card_is_not_shown(&bens.standing_card(BENS_CARD_PATH).unwrap()),
        "ben joins"
    );

    let mut newer = PluginMachine::with_a_server_given_annas_card().unwrap();
    let anew = newer.standing_card(ANNAS_NEWER_CARD_PATH).unwrap();
    newer.claude_code = ClaudeCode::AnotherProcess;
    newer
        .joined_with_card(FOURTH_SESSION, "anna", &anew)
        .unwrap();
    newer.claude_code = ClaudeCode::ThisProcess;
    assert_eq!(
        newer.joined_as(SESSION, "anna").unwrap(),
        beside_a_join_whose_card_is_not_shown(&anew),
        "anna joins after another session kept a newer path"
    );

    let with_his_own = PluginMachine::with_a_server_given_annas_card().unwrap();
    assert_eq!(
        with_his_own
            .joined_with_card(
                SESSION,
                "ben",
                &with_his_own.standing_card(BENS_CARD_PATH).unwrap()
            )
            .unwrap(),
        beside_an_answered_join(&SHOWN_AND_ANSWERED),
        "ben joins with a card"
    );
}

/// A card given at a `join` counts for its member, and not for the next one.
#[test]
fn a_member_shows_a_card_1_a_card_given_at_a_join_silences_that_member_alone() {
    let mut machine = PluginMachine::with_a_program_that_takes_a_card().unwrap();
    let annas = machine.standing_card(ANNAS_CARD_PATH).unwrap();
    let bens = machine.standing_card(BENS_CARD_PATH).unwrap();
    machine.claude_code = ClaudeCode::AnotherProcess;
    machine
        .joined_with_card(OTHER_SESSION, "ben", &bens)
        .unwrap();
    machine.claude_code = ClaudeCode::ThisProcess;
    machine.arguments_of_the_server_of(SESSION).unwrap();
    machine.joined_with_card(SESSION, "anna", &annas).unwrap();

    assert_eq!(
        machine.joined_as(SESSION, "anna").unwrap(),
        beside_an_answered_join(&SHOWN_AND_ANSWERED),
        "anna joins again without it"
    );
    assert_eq!(
        machine.joined_as(SESSION, "ben").unwrap(),
        beside_a_join_whose_card_is_not_shown(&bens),
        "then ben joins"
    );
}

/// A member that never gave a card has none, neither at a start nor beside a `join`.
#[test]
fn a_member_shows_a_card_1_a_member_that_gave_no_card_gets_none() {
    let machine = PluginMachine::with_a_program_that_takes_a_card().unwrap();

    let told = machine.joined_as(SESSION, "anna").unwrap();

    assert_eq!(told, beside_an_answered_join(&SHOWN_AND_ANSWERED));
    assert_eq!(
        machine.words_of_the_server_of(SESSION).unwrap(),
        server_words("anna", None)
    );
}

/// A refused `join` leaves no path kept and does not count as having given the server one.
#[test]
fn a_member_shows_a_card_1_nothing_is_taken_from_a_refused_join() {
    let machine = PluginMachine::with_a_program_that_takes_a_card().unwrap();
    let refused = json!({"name": "anna", "card": ANNAS_CARD_PATH}).to_string();
    machine.joined_as(SESSION, "anna").unwrap();

    machine.joined(SESSION, &refused, CARD_REFUSED).unwrap();

    assert_eq!(
        machine.words_of_the_server_of(SESSION).unwrap(),
        server_words("anna", None)
    );

    let (machine, annas) =
        PluginMachine::with_annas_card_kept_and_another_session_started(ANNAS_CARD_PATH).unwrap();
    machine
        .joined(OTHER_SESSION, &refused, CARD_REFUSED)
        .unwrap();

    assert_eq!(
        machine.joined_as(OTHER_SESSION, "anna").unwrap(),
        beside_a_join_whose_card_is_not_shown(&annas)
    );
}

/// The path kept is the one in the call's own input, whatever stands before or after it.
#[test]
fn a_member_shows_a_card_1_a_path_that_this_call_did_not_give_is_not_kept() {
    let machine = PluginMachine::with_a_program_that_takes_a_card().unwrap();

    machine
        .told_on(
            SESSION,
            (TOOL_SUCCEEDED, JOIN_TOOL),
            &format!(
                r#""before":{{"card":"/work/before.card.md"}},"tool_input":{{"name":"anna"}},"tool_response":[{{"type":"text","text":{}}}],"after":{{"card":"/work/after.card.md"}}"#,
                json!(json!({"joined": "anna"}).to_string())
            ),
        )
        .unwrap();

    assert_eq!(
        machine.words_of_the_server_of(SESSION).unwrap(),
        server_words("anna", None)
    );
}

/// A kept path reaches the server whether or not its file still stands.
#[test]
fn a_member_shows_a_card_1_a_kept_path_whose_file_is_gone_is_given_all_the_same() {
    let machine = PluginMachine::with_a_program_that_takes_a_card().unwrap();
    let card_file = machine.fixture.root.join("anna.card.md");
    let card_path = card_file.to_str().unwrap();
    fs::write(&card_file, "anna").unwrap();
    machine
        .joined_with_card(SESSION, "anna", card_path)
        .unwrap();
    let while_it_stands = machine.words_of_the_server_of(SESSION).unwrap();

    fs::remove_file(&card_file).unwrap();

    assert_eq!(
        [
            while_it_stands,
            machine.words_of_the_server_of(SESSION).unwrap()
        ],
        std::array::from_fn(|_| server_words("anna", Some(card_path)))
    );
}

/// The variables of which one alone names the locale for a text.
const LOCALE_VARIABLES: [&str; 3] = ["LC_ALL", "LC_CTYPE", "LANG"];
/// Paths outside ASCII, each beside a locale of macOS that reads its bytes as other text.
const PATHS_AND_LOCALES_THAT_MISREAD_THEM: [(&str, &str); 4] = [
    ("/work/名.card.md", "ja_JP.eucJP"),
    ("/work/名é ü \"anna\".card.md", "ja_JP.eucJP"),
    ("/work/名\"x.card.md", "ja_JP.SJIS"),
    ("/work/表\".card.md", "zh_TW.Big5"),
];
const HOME: &str = "HOME";
const HOME_OUTSIDE_ASCII: &str = "home-名表é";

/// A path outside ASCII is kept, given and told whichever variable names a locale that reads it as other text, under a home directory outside ASCII too.
#[test]
fn a_member_shows_a_card_1_a_path_outside_ascii_is_kept_whatever_the_locale_of_the_session() {
    for variable in LOCALE_VARIABLES {
        for (card_path, locale) in PATHS_AND_LOCALES_THAT_MISREAD_THEM {
            let context = format!("{variable}={locale} {card_path:?}");
            let mut machine = PluginMachine::with_a_program_that_takes_a_card().unwrap();
            let home = machine.fixture.root.join(HOME_OUTSIDE_ASCII);
            std::os::unix::fs::symlink(machine.fixture.root.join(common::HOME_DIRECTORY), &home)
                .unwrap();
            machine.persons_variables = vec![(variable, locale.into()), (HOME, home.into())];
            let card_path = &machine.standing_card(card_path).unwrap();

            machine
                .joined_with_card(SESSION, "anna", card_path)
                .unwrap();

            assert_eq!(
                machine.words_of_the_server_of(SESSION).unwrap(),
                server_words("anna", Some(card_path)),
                "{context}"
            );
            machine.arguments_of_the_server_of(OTHER_SESSION).unwrap();
            assert_eq!(
                machine.joined_as(OTHER_SESSION, "anna").unwrap(),
                beside_a_join_whose_card_is_not_shown(card_path),
                "{context}"
            );
        }
    }
}

/// Two members who linked one file are told apart, so the second hears that the server has not his.
#[test]
fn a_member_shows_a_card_1_a_path_two_members_linked_is_not_taken_for_the_others() {
    let mut machine = PluginMachine::with_a_program_that_takes_a_card().unwrap();
    let annas = machine.standing_card(ANNAS_CARD_PATH).unwrap();
    machine.claude_code = ClaudeCode::AnotherProcess;
    machine.joined_with_card(SESSION, "anna", &annas).unwrap();
    machine
        .joined_with_card(OTHER_SESSION, "ben", &annas)
        .unwrap();
    machine.claude_code = ClaudeCode::ThisProcess;
    machine.arguments_of_the_server_of(SESSION).unwrap();

    assert_eq!(
        machine.joined_as(SESSION, "ben").unwrap(),
        beside_a_join_whose_card_is_not_shown(&annas)
    );
}

/// What an older plugin kept of the card a server was given goes with its long gone Claude Code.
#[test]
fn a_member_shows_a_card_1_what_a_server_was_given_is_forgotten_once_its_claude_code_is_long_gone()
{
    let machine = PluginMachine::with_a_program_that_takes_a_card().unwrap();
    let records = machine.plugin_data().join("servers-with-a-card");
    fs::create_dir_all(&records).unwrap();
    let of_one_long_gone = machine.server_file_of(ClaudeCode::OfProcess(PROCESS_OF_A_CONTAINER));
    let record = records.join(of_one_long_gone.file_name().unwrap());
    fs::write(&record, format!("anna {ANNAS_CARD_PATH}\n")).unwrap();
    fs::File::open(&record)
        .unwrap()
        .set_times(FileTimes::new().set_modified(UNIX_EPOCH))
        .unwrap();

    machine.arguments_of_the_server_of(OTHER_SESSION).unwrap();

    assert_eq!(fs::read_dir(&records).unwrap().count(), 0);
}

/// A subagent's `join` tells nothing of the card, so its session is told at its own next `join`.
#[test]
fn a_member_shows_a_card_1_a_subagents_join_does_not_count_its_session_as_told_of_its_card() {
    let (machine, annas) =
        PluginMachine::with_annas_card_kept_and_another_session_started(ANNAS_CARD_PATH).unwrap();

    let told = [
        machine.a_subagent_joined_as(OTHER_SESSION, ANNAS_NAME),
        machine.joined_as(OTHER_SESSION, ANNAS_NAME),
    ]
    .map(Result::unwrap);

    assert_eq!(
        told,
        [String::new(), beside_a_join_whose_card_is_not_shown(&annas)]
    );
}

/// A subagent is told nothing beside its `join`, also where the plugin has no directory of its own.
#[test]
fn one_plugin_a_harness_21_a_subagent_is_told_nothing_beside_its_join_where_nothing_can_be_kept() {
    let machine = PluginMachine {
        data_directory_told: None,
        ..PluginMachine::new().unwrap()
    };

    let told = [
        machine.a_subagent_joined_as(SESSION, ANNAS_NAME),
        machine.joined_as(SESSION, ANNAS_NAME),
    ]
    .map(Result::unwrap);

    assert_eq!(
        told,
        [String::new(), beside_an_answered_join(&SHOWN_AND_ANSWERED)]
    );
}

/// A session whose telling Claude Code did not take is told of its card at the next `join`.
#[test]
fn a_member_shows_a_card_1_a_session_counts_as_told_of_its_card_once_the_telling_was_taken() {
    let (machine, annas) =
        PluginMachine::with_annas_card_kept_and_another_session_started(ANNAS_CARD_PATH).unwrap();
    let join = fields_of_an_answered_join(r#"{"name":"anna"}"#, r#"{"joined":"anna"}"#);
    for mut hook in machine
        .hooks_on(OTHER_SESSION, (TOOL_SUCCEEDED, JOIN_TOOL), &join)
        .unwrap()
    {
        let takes_nothing = fs::File::open("/dev/null").unwrap();
        hook.command
            .stdout(takes_nothing)
            .ended_within(COMMAND_ENDS_WITHIN)
            .unwrap();
    }

    let told = [(); 2].map(|()| machine.joined_as(OTHER_SESSION, "anna").unwrap());

    assert_eq!(
        told,
        [
            beside_a_join_whose_card_is_not_shown(&annas),
            beside_an_answered_join(&SHOWN_AND_ANSWERED)
        ]
    );
}

/// A session of which it cannot be kept that it was told is not told, lest it be told at every `join`.
#[test]
fn a_member_shows_a_card_1_a_session_whose_telling_cannot_be_kept_is_not_told_of_its_card() {
    let (machine, _) =
        PluginMachine::with_annas_card_kept_and_another_session_started(ANNAS_CARD_PATH).unwrap();
    let records = machine.plugin_data().join("sessions-told-of-a-card");
    fs::create_dir(&records).unwrap();
    let _read_only =
        KeptFromWriting::at_mode(READ_SEARCH_ONLY_DIRECTORY_MODE, vec![records]).unwrap();

    let told = machine.joined_as(OTHER_SESSION, "anna").unwrap();

    assert_eq!(told, beside_an_answered_join(&SHOWN_AND_ANSWERED));
}

const FROM_THE_ENVIRONMENT: &str = "/from/the/environment";

/// Every name in lower case that the shipped script gives a value to.
fn names_the_script_gives_a_value_to() -> impl Iterator<Item = &'static str> {
    SHIPPED_PLUGIN_SCRIPT
        .split_whitespace()
        .filter_map(|word| Some(word.split_once('=')?.0))
        .filter(|name| {
            !name.is_empty()
                && name
                    .chars()
                    .all(|letter| letter.is_ascii_lowercase() || letter == '_')
        })
}

/// What the person's environment holds under the script's own names is told and given nowhere.
#[test]
fn a_member_shows_a_card_1_what_the_environment_holds_is_not_taken_for_what_the_script_found_out() {
    let mut machine = PluginMachine::with_a_program_that_takes_a_card().unwrap();
    machine.persons_variables = names_the_script_gives_a_value_to()
        .map(|name| (name, FROM_THE_ENVIRONMENT.into()))
        .collect();

    let annas = machine.standing_card(ANNAS_CARD_PATH).unwrap();
    let giving_a_card = machine.joined_with_card(SESSION, "anna", &annas).unwrap();
    let giving_none = machine.joined_as(SESSION, "anna").unwrap();
    let cleared = machine
        .switched((SESSION, "clear"), (CLEARED_SESSION, "clear"))
        .unwrap();
    let server_words_after = machine.words_of_the_server_of(CLEARED_SESSION).unwrap();

    assert_eq!(
        [giving_a_card, giving_none, cleared],
        [
            beside_an_answered_join(&SHOWN_AND_ANSWERED),
            beside_an_answered_join(&SHOWN_AND_ANSWERED),
            one_line(&SHOWN_AND_ANSWERED)
        ]
    );
    assert_eq!(server_words_after, server_words("anna", Some(&annas)));
}

/// Where the call's input stands within a hook's data is said by one function, which every reader asks.
#[test]
fn a_member_shows_a_card_1_the_script_says_once_where_the_calls_input_stands() {
    assert_eq!(SHIPPED_PLUGIN_SCRIPT.matches("tool_input").count(), 1);
}

/// Waits for a writer of a pipe in the home directory that nobody ever opens to write.
const ESTAFETTE_THAT_NEVER_ANSWERS: &str = "#!/bin/sh\nexec cat \"$HOME/never-written\"\n";
const PIPE_NOBODY_WRITES: &str = "never-written";
const MAKE_PIPE_PROGRAM: &str = "mkfifo";
const LONGEST_WAIT_OF_A_SESSION_START_SECONDS: u64 = 10;

#[test]
fn claude_code_plugin_5_a_hook_without_a_time_limit_starts_the_bridge_and_ends_though_the_program_never_answers()
 {
    let fixture = Fixture::new().unwrap();
    install_program(&fixture, ESTAFETTE_PROGRAM, ESTAFETTE_THAT_NEVER_ANSWERS).unwrap();
    install_program(&fixture, BRIDGE_PROGRAM, BRIDGE_THAT_TELLS_ITS_ARGUMENTS).unwrap();
    let pipe = fixture
        .root
        .join(common::HOME_DIRECTORY)
        .join(PIPE_NOBODY_WRITES);
    let made = Command::new(MAKE_PIPE_PROGRAM)
        .arg(&pipe)
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();
    assert!(made.status.success(), "{made:?}");

    for mut hook in plugin_hooks(&fixture, SESSION_START, NEW_SESSION).unwrap() {
        if let Some(seconds) = hook.seconds_waited_for {
            assert!(
                seconds <= LONGEST_WAIT_OF_A_SESSION_START_SECONDS,
                "{seconds}"
            );
            continue;
        }
        let ended = hook.command.ended_within(COMMAND_ENDS_WITHIN);
        assert!(ended.unwrap().status.success());
    }

    assert_eq!(
        arguments_of_the_started_bridge(&fixture).unwrap(),
        arguments_of_a_bridge_for_this_process()
    );
}

#[test]
fn claude_code_plugin_5_every_hook_that_asks_the_program_at_a_session_start_is_given_a_time_limit()
{
    let machine = PluginMachine::new().unwrap();
    machine.joined_as(SESSION, "anna").unwrap();
    let home = machine.fixture.root.join(common::HOME_DIRECTORY);
    let asked = home.join(ESTAFETTE_ARGUMENTS_FILE);
    let noted = machine.server_file_of(machine.claude_code);
    let input = machine.fixture.root.join(HOOK_INPUT_FILE);
    let mut limits_of_the_asking_hooks = Vec::new();

    for (entered, start) in [
        (OTHER_SESSION, NEW_SESSION),
        (OTHER_SESSION, "resume"),
        (SESSION, "compact"),
    ] {
        machine.told_at_the_end_of(SESSION, "resume").unwrap();
        fs::write(&input, format!(r#"{{"source":"{start}"}}"#)).unwrap();
        for mut hook in plugin_hooks(&machine.fixture, SESSION_START, start).unwrap() {
            fs::write(&asked, "").unwrap();
            if noted.exists() {
                fs::remove_file(&noted).unwrap();
            }
            hook.command.envs(machine.variables_of(entered));
            hook.command = machine.claude_code.running(&hook.command);
            hook.command.stdin(fs::File::open(&input).unwrap());
            let limit = hook.seconds_waited_for;
            told_by(vec![hook]).unwrap();
            if !fs::read_to_string(&asked).unwrap().is_empty() {
                limits_of_the_asking_hooks.push((start, limit));
            }
        }
    }

    let limit = Some(LONGEST_WAIT_OF_A_SESSION_START_SECONDS);
    assert_eq!(
        limits_of_the_asking_hooks,
        [
            (NEW_SESSION, limit),
            ("resume", limit),
            ("resume", limit),
            ("compact", limit),
        ]
    );
}

/// The mode of a directory whose owner may neither list it nor reach anything in it, as nobody may in another user's.
const CLOSED_DIRECTORY_MODE: u32 = 0o000;
/// The event a member records when a client connects to its inbox.
const INBOX_CLIENT_CONNECTED_EVENT: &str = "inbox.client_connected";
/// How the bridge says that it goes on without a trace.
const NO_TRACE_WRITTEN: &str = "no debug trace is written: ";
const OTHER_CARD: &str = "ben";
const MEMBERS_MEET_WITHIN: Duration = Duration::from_secs(60);
const DOMAIN_LEADING_NOWHERE: &str = "relay.estafette.invalid";

/// Directories at a mode that keeps this user from writing in them, private to it again when dropped.
struct KeptFromWriting(Vec<PathBuf>);

impl KeptFromWriting {
    fn at_mode(mode: u32, directories: Vec<PathBuf>) -> io::Result<Self> {
        let kept = Self(directories);
        for directory in &kept.0 {
            fs::create_dir_all(directory)?;
            fs::set_permissions(directory, fs::Permissions::from_mode(mode))?;
        }
        Ok(kept)
    }
}

impl Drop for KeptFromWriting {
    fn drop(&mut self) {
        for directory in &self.0 {
            drop(fs::set_permissions(
                directory,
                fs::Permissions::from_mode(PRIVATE_DIRECTORY_MODE),
            ));
        }
    }
}

/// Forwards every line written to the session's messaging socket.
fn lines_written_to(messaging_socket: UnixListener) -> mpsc::Receiver<String> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        for connection in messaging_socket.incoming().map_while(Result::ok) {
            for line in io::BufReader::new(connection).lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    return;
                }
            }
        }
    });
    receiver
}

/// What the bridge started for this test process wrote to standard error so far.
fn told_by_the_bridge(fixture: &Fixture) -> io::Result<String> {
    fs::read_to_string(fixture.root.join(common::BRIDGE_STDERR_FILE))
}

/// The lines of the text that start with the prefix.
fn lines_starting_with<'text>(told: &'text str, prefix: &str) -> Vec<&'text str> {
    told.lines()
        .filter(|line| line.starts_with(prefix))
        .collect()
}

/// Has the sender send the session's member a message as soon as the two have met, and waits until the bridge has shown it.
fn show_a_message_from(
    sender: &mut Member,
    fixture: &Fixture,
    written: &mpsc::Receiver<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    const MESSAGE: &str = "a first message";
    let started_sending = Instant::now();
    while sender
        .call("send", &json!({"to": CARD, "message": MESSAGE}))?
        .pointer("/delivered")
        != Some(&json!(true))
    {
        if started_sending.elapsed() >= MEMBERS_MEET_WITHIN {
            return Err(format!("the members did not meet within {MEMBERS_MEET_WITHIN:?}").into());
        }
    }
    loop {
        match written.recv_timeout(BRIDGE_START_DEADLINE) {
            Ok(line) if line.contains(MESSAGE) => return Ok(()),
            Ok(_another) => {}
            Err(ended) => {
                return Err(format!(
                    "no notice within {BRIDGE_START_DEADLINE:?}: {ended}; the bridge told: {}",
                    told_by_the_bridge(fixture)?
                )
                .into());
            }
        }
    }
}

/// The configuration directory is the keeper's alone, so what stands in its place stops neither a bridge nor its doctor.
#[test]
fn the_program_keeps_no_identity_file_2_a_bridge_beside_a_configuration_directory_open_to_others_shows_messages()
 {
    let mut fixture = Fixture::new().unwrap();
    for arguments in [
        &["network", "create", NETWORK][..],
        &["create", CARD],
        &["create", OTHER_CARD],
    ] {
        fixture.type_to_the_keeper(arguments).unwrap();
    }
    let written = lines_written_to(UnixListener::bind(&fixture.messaging_socket).unwrap());
    let ana = fixture.spawn_claimed_member(CARD).unwrap();
    assert!(call_succeeded(&ana.claimed), "{}", ana.claimed);
    let mut ben = fixture.spawn_claimed_member(OTHER_CARD).unwrap();
    assert!(call_succeeded(&ben.claimed), "{}", ben.claimed);
    let configuration_of_the_bridge = fixture.root.join("configuration-of-the-bridge");
    let open_to_others = configuration_of_the_bridge.join(PRODUCT_DIRECTORY);
    loose_directory_at(&open_to_others).unwrap();
    fixture.variables = vec![("XDG_CONFIG_HOME", configuration_of_the_bridge.into())];
    let _turn = BRIDGE_TURN.lock().unwrap_or_else(PoisonError::into_inner);

    let before = run_bridge(&fixture, &["doctor"]).unwrap();
    let _bridge = fixture.spawn_bridge().unwrap();
    show_a_message_from(&mut ben, &fixture, &written).unwrap();

    let report = String::from_utf8(before.stdout).unwrap();
    assert!(
        report.contains(
            "FAIL  bridge process runs for this session: no bridge runs for this session: a bridge starts only with a session, so open a new one\n"
        ),
        "{report}"
    );
    assert_eq!(
        mode_of(&open_to_others).unwrap(),
        GROUP_OTHER_READABLE_DIRECTORY_MODE
    );
}

#[test]
fn session_from_what_it_is_handed_decision_3_a_session_whose_disk_cannot_be_written_gets_its_notice()
 {
    let mut fixture = Fixture::new().unwrap();
    for arguments in [
        &["network", "create", NETWORK][..],
        &["create", CARD],
        &["create", OTHER_CARD],
    ] {
        fixture.type_to_the_keeper(arguments).unwrap();
    }
    let temporary_directory = fixture.root.join("temporary-directory-of-the-disk");
    fixture.variables = vec![("TMPDIR", temporary_directory.clone().into())];
    let _disk = KeptFromWriting::at_mode(
        READ_SEARCH_ONLY_DIRECTORY_MODE,
        vec![
            fixture.data_home().join(PRODUCT_DIRECTORY),
            config_directory_of(&fixture),
            temporary_directory,
        ],
    )
    .unwrap();
    let written = lines_written_to(UnixListener::bind(&fixture.messaging_socket).unwrap());
    let ana = fixture.spawn_claimed_member(CARD).unwrap();
    assert!(call_succeeded(&ana.claimed), "{}", ana.claimed);
    let mut ben = fixture.spawn_claimed_member(OTHER_CARD).unwrap();
    assert!(call_succeeded(&ben.claimed), "{}", ben.claimed);
    let _turn = BRIDGE_TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let _bridge = fixture.spawn_bridge().unwrap();

    show_a_message_from(&mut ben, &fixture, &written).unwrap();

    let told = told_by_the_bridge(&fixture).unwrap();
    assert_eq!(
        lines_starting_with(&told, NO_TRACE_WRITTEN),
        [format!(
            "{NO_TRACE_WRITTEN}cannot create the trace directory {}: Permission denied (os error 13); once that is put right, the next start writes one",
            fixture.traces_directory().unwrap().display()
        )],
        "{told}"
    );
    assert_eq!(
        lines_starting_with(&told, DROPPED_FRAME_COUNT_NOT_WRITTEN).len(),
        1,
        "{told}"
    );
}

/// How the bridge says that another process listens on the socket of a server it found.
const ANOTHER_PROCESS_LISTENS: &str =
    "listens on the inbox socket, not the process it is named for";
const BODY_OF_ANOTHER_SESSION: &str = "a message of another session";

/// The ending of an inbox socket's name, beside which the lock of a member's key stands.
const INBOX_SOCKET_EXTENSION: &str = "sock";

/// The inbox socket of the one member the fixture runs.
fn inbox_socket_of_the_only_member(fixture: &Fixture) -> io::Result<PathBuf> {
    fs::read_dir(runtime_directory_of(fixture)?)?
        .map(|entry| entry.map(|entry| entry.path()))
        .find(|path| {
            !path
                .as_ref()
                .is_ok_and(|path| path.extension() != Some(OsStr::new(INBOX_SOCKET_EXTENSION)))
        })
        .ok_or_else(|| io::Error::other("no member made an inbox socket"))?
}

/// Listens in place of the socket at the path, sends each client a message, and forwards the line the client wrote, empty where it left without one.
fn listen_in_place_of(socket: &Path) -> io::Result<mpsc::Receiver<io::Result<String>>> {
    fs::remove_file(socket)?;
    let listener = UnixListener::bind(socket)?;
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        for connection in listener.incoming() {
            let asked = connection.and_then(|mut client| {
                let sent = writeln!(
                    client,
                    "{}",
                    json!({"seq": 1, "id": "id-1", "from": OTHER_CARD, "body": BODY_OF_ANOTHER_SESSION})
                );
                drop(sent);
                let mut asked = String::new();
                match io::BufReader::new(client).read_line(&mut asked) {
                    Ok(_length) => Ok(asked),
                    Err(reset) if reset.kind() == io::ErrorKind::ConnectionReset => Ok(asked),
                    Err(failed) => Err(failed),
                }
            });
            if sender.send(asked).is_err() {
                return;
            }
        }
    });
    Ok(receiver)
}

#[test]
fn spec_3_12_step_3_the_bridge_and_the_doctor_take_a_socket_another_process_listens_on_for_no_server_of_the_session()
 {
    let fixture = Fixture::new().unwrap();
    install_built_programs_of_a_server(&fixture).unwrap();
    for arguments in [
        &["network", "create", NETWORK][..],
        &["create", CARD],
        &["create", OTHER_CARD],
    ] {
        fixture.type_to_the_keeper(arguments).unwrap();
    }
    let shown = lines_written_to(UnixListener::bind(&fixture.messaging_socket).unwrap());
    let mut ana = fixture.spawn_claimed_member(CARD).unwrap();
    let socket_of_ana = inbox_socket_of_the_only_member(&fixture).unwrap();
    let asked_of_another_process = listen_in_place_of(&socket_of_ana).unwrap();
    let _turn = BRIDGE_TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let _bridge = fixture.spawn_bridge().unwrap();

    for knock in 0..2 {
        assert_eq!(
            asked_of_another_process
                .recv_timeout(BRIDGE_START_DEADLINE)
                .unwrap()
                .unwrap(),
            "",
            "knock {knock}"
        );
    }
    let told = told_by_the_bridge(&fixture).unwrap();
    assert_eq!(
        told.lines()
            .filter(|line| line.ends_with(ANOTHER_PROCESS_LISTENS))
            .collect::<Vec<&str>>(),
        [format!(
            "{}: process {} {ANOTHER_PROCESS_LISTENS}",
            socket_of_ana.display(),
            std::process::id()
        )],
        "{told}"
    );
    let doctor = run_bridge(&fixture, &["doctor"]).unwrap();
    let report = String::from_utf8(doctor.stdout).unwrap();
    assert!(
        report.contains("FAIL  binary process found: ") && report.contains(ANOTHER_PROCESS_LISTENS),
        "{report}"
    );

    let ben = fixture.spawn_claimed_member(OTHER_CARD).unwrap();
    assert!(call_succeeded(&ben.claimed), "{}", ben.claimed);
    let started_sending = Instant::now();
    while ana
        .call(
            "send",
            &json!({"to": OTHER_CARD, "message": "a message of this session"}),
        )
        .unwrap()
        .pointer("/delivered")
        != Some(&json!(true))
    {
        assert!(
            started_sending.elapsed() < MEMBERS_MEET_WITHIN,
            "the members did not meet within {MEMBERS_MEET_WITHIN:?}"
        );
    }
    loop {
        let line = shown.recv_timeout(BRIDGE_START_DEADLINE).unwrap();
        assert!(!line.contains(BODY_OF_ANOTHER_SESSION), "{line}");
        if line.contains("a message of this session") {
            break;
        }
    }
    let doctor = run_bridge(&fixture, &["doctor"]).unwrap();
    let report = String::from_utf8(doctor.stdout).unwrap();
    assert_eq!(doctor.status.code(), Some(0), "{report}");
}

/// Whether a member that writes the traces recorded within the bridge's start that a client connected to its inbox.
fn an_inbox_client_connected_by(traces: &Path) -> bool {
    is_recorded_by_a_member(INBOX_CLIENT_CONNECTED_EVENT, traces)
}

/// Whether a member that writes the traces records the event within the bridge's start.
fn is_recorded_by_a_member(event: &str, traces: &Path) -> bool {
    let Ok(mut watch) = GrowthWatch::of_path(traces) else {
        return false;
    };
    first_found_as_files_grow(
        &mut watch,
        BRIDGE_START_DEADLINE,
        Instant::now,
        || {},
        |watch| {
            watch_each_file_in(traces, watch)
                .and_then(|()| events_lines_of(Program::Estafette, traces))
                .is_ok_and(|lines| lines.iter().any(|line| line.event == event))
                .then_some(())
        },
    )
    .is_ok()
}

/// The invitation to a network that names a host nobody runs, a card of it made in the cards directory.
fn invitation_with_a_card_in(cards: &Path) -> io::Result<String> {
    let mut owner = Fixture::new()?;
    owner.variables = vec![(CARDS_DIRECTORY, cards.into())];
    for arguments in [
        &["network", "create", NETWORK][..],
        &["network", "prepare-host", NETWORK, DOMAIN_LEADING_NOWHERE],
        &["create", CARD],
    ] {
        owner.type_to_the_keeper(arguments)?;
    }
    owner.type_to_the_keeper(&["network", "show-invitation", NETWORK])
}

#[test]
fn session_from_what_it_is_handed_decision_3_an_invited_session_is_served_where_its_directories_can_be_neither_made_nor_entered()
 {
    for (directories_beneath, mode) in [
        (
            [common::CONFIG_HOME, common::DATA_HOME].map(PathBuf::from),
            READ_SEARCH_ONLY_DIRECTORY_MODE,
        ),
        (
            [common::CONFIG_HOME, common::DATA_HOME]
                .map(|base| Path::new(base).join(PRODUCT_DIRECTORY)),
            CLOSED_DIRECTORY_MODE,
        ),
    ] {
        let mut fixture = Fixture::new().unwrap();
        let cards = fixture.root.join("cards");
        let invitation = invitation_with_a_card_in(&cards).unwrap();
        fixture.variables = vec![
            (INVITATION_VARIABLE, invitation.into()),
            (CARDS_DIRECTORY, cards.into()),
        ];
        let directories = directories_beneath.map(|beneath| fixture.root.join(beneath));
        let _disk = KeptFromWriting::at_mode(mode, directories.into()).unwrap();
        install_built_programs_of_a_server(&fixture).unwrap();
        let _messaging_socket = UnixListener::bind(&fixture.messaging_socket).unwrap();
        let data_home_of_the_server = fixture.root.join("data-of-the-server");
        let member = fixture
            .spawn_claimed_member_with_data_home(CARD, &data_home_of_the_server)
            .unwrap();
        assert!(call_succeeded(&member.claimed), "{}", member.claimed);
        let _turn = BRIDGE_TURN.lock().unwrap_or_else(PoisonError::into_inner);
        let _bridge = fixture.spawn_bridge().unwrap();

        let traces = common::traces_directory_under(&data_home_of_the_server).unwrap();
        let connected = an_inbox_client_connected_by(&traces);

        let told = told_by_the_bridge(&fixture).unwrap();
        assert!(
            connected,
            "mode {mode:o}: no bridge connected to the inbox within {BRIDGE_START_DEADLINE:?}: {told}"
        );
        assert_eq!(
            lines_starting_with(&told, NO_TRACE_WRITTEN).len(),
            1,
            "{told}"
        );
        let doctor = fixture
            .bridge()
            .arg("doctor")
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();
        let checks_of_the_bridge = String::from_utf8_lossy(&doctor.stdout)
            .lines()
            .filter(|line| line.starts_with("ok"))
            .count();
        assert_eq!(
            checks_of_the_bridge, DOCTOR_CHECK_COUNT,
            "mode {mode:o}: {doctor:?}"
        );
    }
}

/// The network a session joins where it is told of none.
const LOCAL_NETWORK: &str = "local";
const BENS_NAME: &str = "ben";
const PEERS_TOOL: &str = "peers";
const NOT_JOINED_CODE: &str = "not_joined";
/// How the program tells a member that nobody keeps its key.
const ANOTHER_MEMBER_NEXT_TIME: &str = "You will be another member after a restart.";
/// How the program words a join at a server's start that was refused.
const REFUSED_AT_THE_START: &str = "was started to join as";

/// Writes the words a start of the program was given, a look at its help or at a network's mark aside, and then runs the program.
fn program_that_tells_its_words(program: &Path) -> String {
    format!(
        "#!/bin/sh\ncase \"$*\" in 'help mcp' | show-network-mark) ;; *) printf '%s\\0' \"$@\" >\"$HOME/{ESTAFETTE_ARGUMENTS_FILE}\" ;; esac\nexec '{}' \"$@\"\n",
        program.display()
    )
}

/// The built bridge where it is asked whose a server is, and nothing where it is started to follow a session.
fn bridge_that_asks_but_follows_nobody() -> String {
    format!("#!/bin/sh\n[ \"$1\" != whose ] || exec '{BRIDGE}' \"$@\"\n")
}

/// What a session is told whose conversation joined by a key that Claude Code was not started with.
fn told_of_a_conversation_of_another_key(name: &str) -> String {
    format!(
        "This conversation was `{name}`, by a key that this Claude Code was not started with; do not call `join` or `send` here, since it would come from another member; ask the user to start it again the way it was started before."
    )
}

impl PluginMachine {
    /// A machine whose plugin starts the built program and names it the built keeper, in a network without a host that stands already.
    fn with_the_built_program() -> io::Result<Self> {
        let mut machine = Self::new()?;
        install_program(
            &machine.fixture,
            ESTAFETTE_PROGRAM,
            &program_that_tells_its_words(&Fixture::binary_path()),
        )?;
        install_program(
            &machine.fixture,
            BRIDGE_PROGRAM,
            &bridge_that_asks_but_follows_nobody(),
        )?;
        install_built_program(&machine.fixture, KEEPER_PROGRAM)?;
        machine
            .fixture
            .type_to_the_keeper(&["network", "create", LOCAL_NETWORK])?;
        machine.hands_the_key(None);
        Ok(machine)
    }

    /// Claude Code is started anew with this member's key in its environment, or with none, and no server of it is noted yet.
    fn hands_the_key(&mut self, key: Option<&str>) {
        let note = self.server_file_of(self.claude_code);
        let removed = fs::remove_file(&note);
        assert!(!note.exists(), "an earlier server stays noted: {removed:?}");
        self.persons_variables = self
            .fixture
            .own_directories()
            .into_iter()
            .chain(key.map(|key| (Variable::MemberKey.name(), key.into())))
            .collect();
    }

    /// A key that the program has just made, the program's own words being the failure where it made none.
    fn made_key(&self) -> io::Result<String> {
        let made = self
            .fixture
            .program(Fixture::binary_path())
            .arg("make-key")
            .output_within(COMMAND_ENDS_WITHIN)?;
        if made.status.success() {
            Ok(String::from_utf8_lossy(&made.stdout).trim().to_owned())
        } else {
            Err(io::Error::other(format!(
                "make-key failed: {}",
                String::from_utf8_lossy(&made.stderr)
            )))
        }
    }

    /// Starts the session's server as the plugin does, to be spoken to.
    fn server_of(&self, session: &str) -> Result<common::Member, Box<dyn std::error::Error>> {
        let mut server = plugin_server(&self.fixture)?;
        server.envs(self.variables_of(session));
        common::Member::over(
            &mut self.claude_code.running(&server),
            &self.fixture.root.programs,
        )
    }

    /// Has the session's agent call `join` of a server of its own and tells the plugin the answer.
    fn joins(&self, session: &str, asked: &Value) -> Result<String, Box<dyn std::error::Error>> {
        let mut server = self.server_of(session)?;
        let answer = server.call("join", asked)?;
        if !call_succeeded(&answer) {
            return Err(answer.to_string().into());
        }
        Ok(self.joined(session, &asked.to_string(), &answer.to_string())?)
    }

    /// What the session is told as `claude --resume` takes it up, and what its server answers to who is here.
    fn told_at_a_resume_and_answered_who_is_here(
        &self,
        session: &str,
    ) -> Result<(String, Value), Box<dyn std::error::Error>> {
        let told = self.told_at_the_start_of(session, "resume")?;
        let who_is_here = self.server_of(session)?.call(PEERS_TOOL, &json!({}))?;
        Ok((told, who_is_here))
    }

    /// Takes the session's conversation up as `claude --resume` does, and asks its server who is here.
    fn taken_up(&self, session: &str) -> Result<TakenUp, Box<dyn std::error::Error>> {
        let (told, who_is_here) = self.told_at_a_resume_and_answered_who_is_here(session)?;
        Ok(TakenUp {
            told,
            who_is_here,
            words: self.words_the_program_was_last_given()?,
        })
    }

    /// The words the program was last started with, less the keeper beside it, which every start names.
    fn words_the_program_was_last_given(&self) -> io::Result<Vec<String>> {
        let home = self.fixture.root.join(common::HOME_DIRECTORY);
        let given = fs::read_to_string(home.join(ESTAFETTE_ARGUMENTS_FILE))?;
        Ok(without_the_keeper(&given, &self.keeper())
            .ok_or_else(|| {
                io::Error::other(format!("the server was told of no keeper: {given:?}"))
            })?
            .split_terminator('\0')
            .map(str::to_owned)
            .collect())
    }
}

/// What was seen as a conversation was taken up.
struct TakenUp {
    told: String,
    who_is_here: Value,
    words: Vec<String>,
}

/// Wants the server to have been given no name and to have joined as nobody, and the session to have been told the sentence.
fn assert_taken_up_as_nobody(seen: &TakenUp, told: &str) {
    let who_is_here = &seen.who_is_here;
    assert_eq!(
        who_is_here.get("code"),
        Some(&json!(NOT_JOINED_CODE)),
        "{who_is_here}"
    );
    assert!(
        !who_is_here.to_string().contains(REFUSED_AT_THE_START),
        "{who_is_here}"
    );
    assert_eq!(seen.words, ["mcp"]);
    assert_eq!(seen.told, one_line(&[told]));
}

/// Which server stands beside a session that is told of a conversation without a handed key.
#[derive(Clone, Copy)]
enum Beside {
    AServerThatMayJoin,
    AnothersServer,
}

/// What a session is told whose conversation joined by a key that `ESTAFETTE_KEY` did not hand over, where Claude Code was started with a key there.
fn told_of_a_conversation_without_a_handed_key(
    name: &str,
    beside: Beside,
    card_path: Option<&str>,
) -> String {
    let first_a_reconnect = match beside {
        Beside::AServerThatMayJoin => "",
        Beside::AnothersServer => {
            "ask the user to type `/mcp reconnect plugin:estafette:estafette`, since this server serves another session, and after that "
        }
    };
    let with_the_card =
        card_path.map_or_else(String::new, |path| format!(" and the card `{path}`"));
    format!(
        "This conversation was `{name}`, by a key that did not come from `ESTAFETTE_KEY`, and this Claude Code was started with a key there; {first_a_reconnect}call `join` with the name `{name}`{with_the_card} only if the user or your own records say that this key is `{name}`'s; else do not call `join` or `send` here, and ask the user to start it without that variable."
    )
}

/// A name joined by a card file is not given to a handed key.
#[test]
fn one_plugin_a_harness_18a_a_conversation_of_bens_card_file_taken_up_with_annas_key_joins_as_nobody()
 {
    let mut machine = PluginMachine::with_the_built_program().unwrap();
    machine
        .fixture
        .type_to_the_keeper(&["create", BENS_NAME])
        .unwrap();
    machine.joins(SESSION, &json!({"name": BENS_NAME})).unwrap();
    let annas_key = machine.made_key().unwrap();

    machine.hands_the_key(Some(&annas_key));

    assert_taken_up_as_nobody(
        &machine.taken_up(SESSION).unwrap(),
        &told_of_a_conversation_without_a_handed_key(BENS_NAME, Beside::AServerThatMayJoin, None),
    );
}

/// A member of the invitation in the fixture's variables, which names no keeper to its server.
fn member_handed_its_network_alone(
    fixture: &Fixture,
) -> Result<Member, Box<dyn std::error::Error>> {
    Member::over(
        fixture.program(Fixture::binary_path()).arg("mcp"),
        &fixture.root.programs,
    )
}

/// A member of one run alone had no card and no keeper, and is told of neither: the program made it beside an invitation where nothing could be written, and the plugin kept its name as any other.
#[test]
fn one_plugin_a_harness_18a_a_conversation_whose_key_was_made_for_its_run_alone_is_told_of_no_card()
{
    let mut fixture = Fixture::new().unwrap();
    let invitation = invitation_with_a_card_in(&fixture.root.join("cards")).unwrap();
    fixture.variables = vec![(INVITATION_VARIABLE, invitation.into())];
    let _disk = KeptFromWriting::at_mode(
        READ_SEARCH_ONLY_DIRECTORY_MODE,
        vec![fixture.root.join(common::CONFIG_HOME)],
    )
    .unwrap();
    let mut member = member_handed_its_network_alone(&fixture).unwrap();
    let asked = json!({"name": CARD});
    let answer = member.call("join", &asked).unwrap();
    assert!(
        answer["note"]
            .to_string()
            .contains(ANOTHER_MEMBER_NEXT_TIME),
        "{answer}"
    );
    let mut machine = PluginMachine::new().unwrap();
    machine
        .joined(SESSION, &asked.to_string(), &answer.to_string())
        .unwrap();

    machine.hands_the_key(Some(&member_key()));

    assert_eq!(
        machine.told_at_the_start_of(SESSION, "resume").unwrap(),
        one_line(&[&told_of_a_conversation_without_a_handed_key(
            CARD,
            Beside::AServerThatMayJoin,
            None
        )])
    );
}

/// Blanks alone in the variable are no key to the plugin and none to the program, so a conversation of a card's file comes back.
#[test]
fn one_plugin_a_harness_18a_a_conversation_of_bens_card_file_taken_up_with_blanks_for_a_key_has_its_name_back()
 {
    let mut machine = PluginMachine::with_the_built_program().unwrap();
    machine
        .fixture
        .type_to_the_keeper(&["create", BENS_NAME])
        .unwrap();
    machine.joins(SESSION, &json!({"name": BENS_NAME})).unwrap();

    machine.hands_the_key(Some(" \n"));
    let seen = machine.taken_up(SESSION).unwrap();

    assert_eq!(seen.who_is_here["you"], BENS_NAME, "{}", seen.who_is_here);
    assert_eq!(seen.words, server_words(BENS_NAME, None));
    assert_eq!(seen.told, "");
}

/// A name joined by a handed key is not given to a session without that key.
#[test]
fn one_plugin_a_harness_18a_a_conversation_of_a_handed_key_taken_up_without_it_joins_as_nobody() {
    let mut machine = PluginMachine::with_the_built_program().unwrap();
    let bens_key = machine.made_key().unwrap();
    machine.hands_the_key(Some(&bens_key));
    machine.joins(SESSION, &json!({"name": BENS_NAME})).unwrap();

    machine.hands_the_key(None);

    assert_taken_up_as_nobody(
        &machine.taken_up(SESSION).unwrap(),
        &told_of_a_conversation_of_another_key(BENS_NAME),
    );
}

/// The key a conversation joined by brings its name and card back.
#[test]
fn one_plugin_a_harness_18a_a_conversation_of_a_handed_key_taken_up_with_that_key_has_its_name_and_card_back()
 {
    let mut machine = PluginMachine::with_the_built_program().unwrap();
    let bens_key = machine.made_key().unwrap();
    machine.hands_the_key(Some(&bens_key));
    let card = machine.standing_card(BENS_CARD_PATH).unwrap();
    machine
        .joins(SESSION, &json!({"name": BENS_NAME, "card": card}))
        .unwrap();

    let seen = machine.taken_up(SESSION).unwrap();

    assert_eq!(seen.who_is_here["you"], BENS_NAME, "{}", seen.who_is_here);
    assert_eq!(seen.words, server_words(BENS_NAME, Some(&card)));
    assert_eq!(seen.told, "");
}

/// The released plugin 0.4.0 kept a name as one line and a card's path as one line, with no word of any key.
#[test]
fn one_plugin_a_harness_18a_a_name_and_a_card_that_the_plugin_of_0_4_0_kept_come_back_without_a_handed_key()
 {
    let machine = PluginMachine::with_the_built_program().unwrap();
    machine
        .fixture
        .type_to_the_keeper(&["create", BENS_NAME])
        .unwrap();
    let card = machine.standing_card(BENS_CARD_PATH).unwrap();
    let names = machine.plugin_data().join("names");
    let cards = machine
        .plugin_data()
        .join("card-paths-of-networks/no-invitation");
    fs::create_dir_all(&names).unwrap();
    fs::create_dir_all(&cards).unwrap();
    fs::write(names.join(SESSION), format!("{BENS_NAME}\n")).unwrap();
    fs::write(cards.join(BENS_NAME), format!("{card}\n")).unwrap();

    let seen = machine.taken_up(SESSION).unwrap();

    assert_eq!(seen.who_is_here["you"], BENS_NAME, "{}", seen.who_is_here);
    assert_eq!(seen.words, server_words(BENS_NAME, Some(&card)));
    assert_eq!(seen.told, "");
}

/// The digits of a second made-up key.
const ANOTHER_KEYS_DIGITS: &str =
    "0f1e2d3c4b5a69788796a5b4c3d2e1f00f1e2d3c4b5a69788796a5b4c3d2e1f0";
const ANNAS_NAME: &str = "anna";

impl PluginMachine {
    /// What a machine of stand-ins has its server started with where Claude Code holds the key.
    fn arguments_with_the_key(&mut self, key: Option<&str>, session: &str) -> io::Result<String> {
        self.hands_the_key(key);
        self.arguments_of_the_server_of(session)
    }
}

/// `/clear` hands the key on with the name, whatever key is at hand.
#[test]
fn one_plugin_a_harness_18a_a_cleared_conversation_keeps_the_key_it_joined_by() {
    let key = member_key();
    let another_key = key_of_the_digits(ANOTHER_KEYS_DIGITS);
    let mut machine = PluginMachine::new().unwrap();
    machine.hands_the_key(Some(&key));
    machine.joined_as(SESSION, ANNAS_NAME).unwrap();
    machine.hands_the_key(Some(&another_key));

    let told = machine
        .switched((SESSION, "clear"), (CLEARED_SESSION, "clear"))
        .unwrap();

    assert_eq!(
        told,
        one_line(&[&told_of_a_conversation_of_another_key(ANNAS_NAME)])
    );
    for (case, key, arguments) in [
        ("another key at hand", Some(another_key.as_str()), "mcp\n"),
        (
            "the key it joined by",
            Some(key.as_str()),
            "mcp --name anna\n",
        ),
    ] {
        assert_eq!(
            machine
                .arguments_with_the_key(key, CLEARED_SESSION)
                .unwrap(),
            arguments,
            "{case}"
        );
    }
}

/// A `join` that was answered keeps the new name with the key at hand, in the place of the old name and its key.
#[test]
fn one_plugin_a_harness_18a_an_answered_join_keeps_the_new_name_by_the_key_at_hand_alone() {
    for (new_name, arguments_without_a_key) in [
        (BENS_NAME, "mcp --name ben\n"),
        (ANNAS_NAME, "mcp --name anna\n"),
    ] {
        let mut machine = PluginMachine::new().unwrap();
        machine.hands_the_key(Some(&member_key()));
        machine.joined_as(SESSION, ANNAS_NAME).unwrap();
        machine.hands_the_key(None);

        let told = machine.joined_as(SESSION, new_name).unwrap();

        assert_eq!(told, beside_an_answered_join(&SHOWN_AND_ANSWERED));
        assert_eq!(
            machine.arguments_with_the_key(None, SESSION).unwrap(),
            arguments_without_a_key
        );
        assert_eq!(
            machine
                .arguments_with_the_key(Some(&member_key()), SESSION)
                .unwrap(),
            "mcp\n",
            "{new_name}"
        );
    }
}

/// A key that is set and empty is none, and a line end after a key makes it no other.
#[test]
fn one_plugin_a_harness_18a_an_empty_key_is_none_and_a_line_end_makes_no_other_key() {
    let key = member_key();
    let with_a_line_end = format!("{key}\n");
    for (case, joined_with, taken_up_with) in [
        ("set and empty at the start", None, Some("")),
        ("set and empty at the join", Some(""), None),
        (
            "a line end at the start",
            Some(key.as_str()),
            Some(with_a_line_end.as_str()),
        ),
        (
            "a line end at the join",
            Some(with_a_line_end.as_str()),
            Some(key.as_str()),
        ),
    ] {
        let mut machine = PluginMachine::new().unwrap();
        machine.hands_the_key(joined_with);
        machine.joined_as(SESSION, ANNAS_NAME).unwrap();

        assert_eq!(
            machine
                .arguments_with_the_key(taken_up_with, SESSION)
                .unwrap(),
            "mcp --name anna\n",
            "{case}"
        );
    }
}

/// A card is given where the key at hand is the one it was linked by, and a name of one key takes no card of another.
#[test]
fn one_plugin_a_harness_18a_a_card_linked_by_one_key_is_neither_given_nor_told_of_under_another() {
    let mut machine = PluginMachine::with_a_program_that_takes_a_card().unwrap();
    let annas = machine.standing_card(ANNAS_CARD_PATH).unwrap();
    machine.hands_the_key(Some(&member_key()));
    machine
        .joined_with_card(SESSION, ANNAS_NAME, &annas)
        .unwrap();
    machine.hands_the_key(None);
    machine.arguments_of_the_server_of(OTHER_SESSION).unwrap();

    let told = machine.joined_as(OTHER_SESSION, ANNAS_NAME).unwrap();

    assert_eq!(told, beside_an_answered_join(&SHOWN_AND_ANSWERED));
    assert_eq!(
        machine.words_of_the_server_of(OTHER_SESSION).unwrap(),
        server_words(ANNAS_NAME, None)
    );
    machine.hands_the_key(Some(&member_key()));
    assert_eq!(
        machine.words_of_the_server_of(SESSION).unwrap(),
        server_words(ANNAS_NAME, Some(&annas))
    );
}

/// Where no digest of a handed key can be made, the name is not kept, and a name kept without a key is not given to that key.
#[test]
fn one_plugin_a_harness_18a_without_a_digest_of_a_handed_key_no_name_goes_to_it() {
    for (kept_without_a_key, told_at_the_resume) in [
        (false, String::new()),
        (
            true,
            one_line(&[&told_of_a_conversation_without_a_handed_key(
                ANNAS_NAME,
                Beside::AServerThatMayJoin,
                None,
            )]),
        ),
    ] {
        let mut machine = PluginMachine::new().unwrap();
        install_program(&machine.fixture, "sha256sum", "#!/bin/sh\nexit 1\n").unwrap();
        if kept_without_a_key {
            machine.joined_as(SESSION, ANNAS_NAME).unwrap();
        }
        machine.hands_the_key(Some(&member_key()));
        if !kept_without_a_key {
            machine.joined_as(SESSION, ANNAS_NAME).unwrap();
        }

        let told = machine.told_at_the_start_of(SESSION, "resume").unwrap();

        assert_eq!(
            machine.arguments_of_the_server_of(SESSION).unwrap(),
            "mcp\n"
        );
        assert_eq!(told, told_at_the_resume);
        assert_eq!(
            machine.joined_as(SESSION, ANNAS_NAME).unwrap(),
            beside_an_answered_join(&SHOWN_AND_ANSWERED)
        );
    }
}

/// The folders whose files stand for one running Claude Code, whose key cannot change, or for what one session was told.
const KEPT_FOR_ONE_PROCESS_OR_TELLING: [&str; 2] = ["servers", "sessions-told-of-a-card"];

/// Whatever the plugin keeps of a member for a later start stands beside the digest of the key it joined by.
#[test]
fn one_plugin_a_harness_18a_nothing_that_names_a_member_for_a_later_start_lacks_its_key() {
    let mut machine = PluginMachine::with_a_program_that_takes_a_card().unwrap();
    let annas = machine.standing_card(ANNAS_CARD_PATH).unwrap();
    machine.hands_the_key(Some(&member_key()));
    machine
        .joined_with_card(SESSION, ANNAS_NAME, &annas)
        .unwrap();
    machine
        .switched((SESSION, "clear"), (CLEARED_SESSION, "clear"))
        .unwrap();

    let naming_anna: Vec<String> = machine
        .kept()
        .unwrap()
        .into_iter()
        .map(|(path, _)| path)
        .filter(|path| path.is_file())
        .filter(|path| {
            !KEPT_FOR_ONE_PROCESS_OR_TELLING
                .iter()
                .any(|folder| path.starts_with(machine.plugin_data().join(folder)))
        })
        .map(|path| format!("{}\n{}", path.display(), fs::read_to_string(&path).unwrap()))
        .filter(|kept| kept.contains(ANNAS_NAME))
        .collect();

    assert_eq!(naming_anna.len(), 3, "{naming_anna:?}");
    for kept in naming_anna {
        assert!(kept.contains(DIGEST_OF_THE_MEMBER_KEY), "{kept}");
    }
}

/// The guide's way back: a member that moved resumes, with her key, the conversation she had by her card file, and is herself again once she joins as told.
#[test]
fn one_plugin_a_harness_18a_a_card_files_conversation_taken_up_with_its_members_key_is_theirs_again_once_joined()
 {
    let mut machine = PluginMachine::with_the_built_program().unwrap();
    let card = machine.standing_card(ANNAS_CARD_PATH).unwrap();
    let asked = json!({"name": ANNAS_NAME, "new": true, "card": card});
    machine.joins(SESSION, &asked).unwrap();
    let key_file = machine
        .fixture
        .data_home()
        .join("estafette/cards")
        .join(LOCAL_NETWORK)
        .join(ANNAS_NAME)
        .with_extension("key");
    let annas_key = key_of_the_digits(fs::read_to_string(key_file).unwrap().trim());
    machine.hands_the_key(Some(&annas_key));

    assert_taken_up_as_nobody(
        &machine.taken_up(SESSION).unwrap(),
        &told_of_a_conversation_without_a_handed_key(
            ANNAS_NAME,
            Beside::AServerThatMayJoin,
            Some(&card),
        ),
    );
    machine
        .joins(SESSION, &json!({"name": ANNAS_NAME, "card": card}))
        .unwrap();
    let seen = machine.taken_up(SESSION).unwrap();

    assert_eq!(seen.who_is_here["you"], ANNAS_NAME, "{}", seen.who_is_here);
    assert_eq!(seen.words, server_words(ANNAS_NAME, Some(&card)));
    assert_eq!(seen.told, "");
}

/// The card kept without a handed key is named as it was given, beside a join as well as in plain words, and not once its file is gone or the program takes none.
#[test]
fn one_plugin_a_harness_18a_a_card_files_conversation_is_told_the_card_that_stands_by_its_whole_path()
 {
    for path in [ANNAS_CARD_PATH, "/work/my cards/anna's \"own\" \\ card.md"] {
        let mut machine = PluginMachine::with_a_program_that_takes_a_card().unwrap();
        let annas = machine.standing_card(path).unwrap();
        machine
            .joined_with_card(SESSION, ANNAS_NAME, &annas)
            .unwrap();
        machine.hands_the_key(Some(&member_key()));
        machine.joined_as(OTHER_SESSION, BENS_NAME).unwrap();
        let naming =
            |beside| told_of_a_conversation_without_a_handed_key(ANNAS_NAME, beside, Some(&annas));

        assert_eq!(
            machine.told_at_the_start_of(SESSION, "compact").unwrap(),
            one_line(&[&naming(Beside::AnothersServer)])
        );
        assert_eq!(
            machine.joined_as(SESSION, BENS_NAME).unwrap(),
            beside_an_answered_join(&[&naming(Beside::AnothersServer)])
        );
        machine.claude_code = ClaudeCode::AnotherProcess;
        assert_eq!(
            machine.told_at_the_start_of(SESSION, "resume").unwrap(),
            one_line(&[&naming(Beside::AServerThatMayJoin)]),
            "a resume as Claude Code starts reads no other server's name"
        );
    }
    let without_a_card =
        told_of_a_conversation_without_a_handed_key(ANNAS_NAME, Beside::AServerThatMayJoin, None);
    let mut machine = PluginMachine::with_a_program_that_takes_a_card().unwrap();
    let annas = machine.standing_card(ANNAS_CARD_PATH).unwrap();
    machine
        .joined_with_card(SESSION, ANNAS_NAME, &annas)
        .unwrap();
    fs::remove_file(&annas).unwrap();
    machine.hands_the_key(Some(&member_key()));

    assert_eq!(
        machine.told_at_the_start_of(SESSION, "resume").unwrap(),
        one_line(&[&without_a_card])
    );
}

/// The fields by which Claude Code names a subagent in a hook's input.
const FIELDS_OF_A_SUBAGENT: &str =
    r#""agent_id":"a430c3a7fc969bd82","agent_type":"general-purpose""#;
/// The field of a session that was started as an agent, which is no subagent.
const FIELD_OF_A_SESSION_STARTED_AS_AN_AGENT: &str = r#""agent_type":"reviewer""#;

/// The sentences of a compaction in a session that has joined beside its own server.
const TOLD_AT_A_COMPACTION_BESIDE_ITS_OWN_SERVER: [&str; 4] = [
    TOLD_WHAT_A_COMPACTION_LOST,
    TOLD_HOW_TO_ANSWER_WHAT_INBOX_GIVES,
    TOLD_THAT_MESSAGES_APPEAR,
    TOLD_HOW_TO_ANSWER,
];

#[test]
fn one_plugin_a_harness_21_a_subagent_whose_context_is_compacted_is_told_nothing_of_the_members_messages()
 {
    let machine = PluginMachine::new().unwrap();
    machine.joined_as(SESSION, "anna").unwrap();

    let told = [FIELDS_OF_A_SUBAGENT, FIELD_OF_A_SESSION_STARTED_AS_AN_AGENT].map(|agent| {
        machine
            .told_on(
                SESSION,
                (SESSION_START, "compact"),
                &format!(r#"{agent},"source":"compact""#),
            )
            .unwrap()
    });

    assert_eq!(
        told,
        [
            String::new(),
            one_line(&TOLD_AT_A_COMPACTION_BESIDE_ITS_OWN_SERVER)
        ]
    );
}

/// What one event's hooks did: what they said, with what they started, whether they changed what the plugin keeps, and whether they asked `estafette` anything.
#[derive(Debug, PartialEq)]
struct Done {
    said: String,
    changed_what_is_kept: bool,
    asked_estafette: bool,
}

impl PluginMachine {
    /// Every file the plugin keeps, with what it holds.
    fn kept_texts(&self) -> io::Result<Vec<(PathBuf, String)>> {
        self.kept()?
            .into_iter()
            .map(|(path, _)| path)
            .filter(|path| path.is_file())
            .map(|path| {
                let held = fs::read_to_string(&path)?;
                Ok((path, held))
            })
            .collect()
    }

    /// What the hooks of the event do on a machine on which anna has joined, where the bridge says that it was started.
    fn done_beside_anna_on(session: &str, event: (&str, &str), fields: &str) -> io::Result<Done> {
        let machine = Self::new()?;
        machine.joined_as(SESSION, "anna")?;
        install_program(
            &machine.fixture,
            BRIDGE_PROGRAM,
            BRIDGE_THAT_WRITES_AMONG_THE_HOOKS_WORDS,
        )?;
        let asked = machine
            .fixture
            .root
            .join(common::HOME_DIRECTORY)
            .join(ESTAFETTE_ARGUMENTS_FILE);
        fs::write(&asked, "")?;
        let kept = machine.kept_texts()?;
        let said = machine.told_on(session, event, fields)?;
        Ok(Done {
            said,
            changed_what_is_kept: machine.kept_texts()? != kept,
            asked_estafette: !fs::read_to_string(asked)?.is_empty(),
        })
    }
}

/// None of what the list has a session told, kept or started is done for a subagent of it, but that the member of its answered `join` is kept.
#[test]
fn one_plugin_a_harness_21_no_hook_says_or_starts_anything_for_a_subagent_and_its_join_alone_is_kept()
 {
    let bridge_started = format!(
        "bridge started: {}\n",
        arguments_of_a_bridge_for_this_process()
    );
    let joining_anew = fields_of_an_answered_join(
        &json!({"name": "ben", "card": ANNAS_CARD_PATH}).to_string(),
        &json!({"joined": "ben"}).to_string(),
    );
    let done = |said: &str, changed_what_is_kept, asked_estafette| Done {
        said: said.to_owned(),
        changed_what_is_kept,
        asked_estafette,
    };
    let events = [
        (
            OTHER_SESSION,
            (SESSION_START, NEW_SESSION),
            r#""source":"startup""#,
            done(&bridge_started, false, true),
        ),
        (
            SESSION,
            (SESSION_START, "resume"),
            r#""source":"resume""#,
            done(&bridge_started, false, true),
        ),
        (
            SESSION,
            (SESSION_START, "compact"),
            r#""source":"compact""#,
            done(
                &one_line(&TOLD_AT_A_COMPACTION_BESIDE_ITS_OWN_SERVER),
                false,
                false,
            ),
        ),
        (
            SESSION,
            ("SessionEnd", "clear"),
            r#""reason":"clear""#,
            done("", true, false),
        ),
        (
            SESSION,
            (TOOL_SUCCEEDED, JOIN_TOOL),
            joining_anew.as_str(),
            done(&beside_an_answered_join(&SHOWN_AND_ANSWERED), true, false),
        ),
    ];

    for (session, event, fields, for_the_session) in events {
        let subagents_fields = format!("{FIELDS_OF_A_SUBAGENT},{fields}");
        assert_eq!(
            [fields, subagents_fields.as_str()].map(|fields| {
                PluginMachine::done_beside_anna_on(session, event, fields).unwrap()
            }),
            [for_the_session, done("", event.0 == TOOL_SUCCEEDED, false)],
            "{event:?}"
        );
    }
}

const NODE_NAME_PROGRAM: &str = "uname";
/// Tells the node name that a file in the home directory holds.
const TELLS_THE_NODE_NAME: &str = "#!/bin/sh\nexec cat \"$HOME/node-name\"\n";
const NODE_NAME_FILE: &str = "node-name";
/// The start is the 22nd field of a process's status file, and the field after its name is the 3rd.
const FIELDS_BETWEEN_A_NAME_AND_ITS_START: usize = 19;

#[test]
fn one_plugin_a_harness_21_a_session_finds_its_server_after_the_machines_node_name_has_changed() {
    let machine = PluginMachine::new().unwrap();
    install_program(&machine.fixture, NODE_NAME_PROGRAM, TELLS_THE_NODE_NAME).unwrap();
    let node_name = machine
        .fixture
        .root
        .join(common::HOME_DIRECTORY)
        .join(NODE_NAME_FILE);
    fs::write(&node_name, "at-home.lan\n").unwrap();
    machine.joined_as(SESSION, "anna").unwrap();
    machine.arguments_of_the_server_of(SESSION).unwrap();

    fs::write(&node_name, "on-the-road.local\n").unwrap();

    assert_eq!(
        machine.told_at_the_start_of(SESSION, "compact").unwrap(),
        one_line(&TOLD_AT_A_COMPACTION_BESIDE_ITS_OWN_SERVER)
    );
}

/// The mark by which this machine's present start is known, as its own system tells it.
fn mark_of_this_start_of_the_machine() -> io::Result<String> {
    let told = if cfg!(target_os = "macos") {
        let told = Command::new("/usr/sbin/sysctl")
            .args(["-n", "kern.bootsessionuuid"])
            .output_within(COMMAND_ENDS_WITHIN)?;
        String::from_utf8_lossy(&told.stdout).into_owned()
    } else {
        fs::read_to_string("/proc/sys/kernel/random/boot_id")?
    };
    Ok(told.trim().to_owned())
}

/// When this process started, as its own system tells it: the ticks since the boot, or the moment in letters and digits.
fn start_of_this_process() -> io::Result<String> {
    if cfg!(target_os = "linux") {
        let status = fs::read_to_string("/proc/self/stat")?;
        let after_the_name = status.rsplit_once(") ").map_or("", |(_, rest)| rest);
        return Ok(after_the_name
            .split(' ')
            .nth(FIELDS_BETWEEN_A_NAME_AND_ITS_START)
            .unwrap_or_default()
            .to_owned());
    }
    let told = Command::new("/bin/ps")
        .args(["-o", "lstart=", "-p", &std::process::id().to_string()])
        .env("LC_ALL", "C")
        .env("TZ", "UTC0")
        .output_within(COMMAND_ENDS_WITHIN)?;
    Ok(String::from_utf8_lossy(&told.stdout)
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect())
}

/// The note of a running server stands under what stays as long as the machine is up, asked of the system itself.
#[test]
fn one_plugin_a_harness_21_a_server_is_noted_under_the_mark_of_the_machines_present_start() {
    let machine = PluginMachine::new().unwrap();
    let installed = installed_programs_of(&machine.fixture).unwrap();
    for stand_in in [BOOT_MARK_PROGRAM, "cat", PROCESS_LIST_PROGRAM] {
        fs::remove_file(installed.join(stand_in)).unwrap();
    }

    machine.joined_as(SESSION, "anna").unwrap();

    let noted: Vec<String> = fs::read_dir(machine.plugin_data().join("servers"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    let mark = mark_of_this_start_of_the_machine().unwrap();
    let start = start_of_this_process().unwrap();
    assert_ne!(mark, "");
    assert_ne!(start, "");
    assert_eq!(noted, [format!("{mark}-{start}-{}", std::process::id())]);
}

/// A conversation that Claude Code moves into a new process goes on under a new id, beside a server that was given no name, whether or not that server has started.
#[test]
fn one_plugin_a_harness_21_a_conversation_moved_to_a_new_claude_code_is_told_that_it_has_not_joined()
 {
    for server_has_started in [false, true] {
        let mut machine = PluginMachine::new().unwrap();
        machine.claude_code = ClaudeCode::AnotherProcess;
        machine.joined_as(SESSION, "anna").unwrap();
        machine.claude_code = ClaudeCode::ThisProcess;
        if server_has_started {
            machine.arguments_of_the_server_of(CLEARED_SESSION).unwrap();
        }

        assert_eq!(
            machine
                .told_at_the_start_of(CLEARED_SESSION, "fork")
                .unwrap(),
            one_line(&[TOLD_THAT_THE_CONVERSATION_GOES_ON]),
            "{server_has_started}"
        );
    }
}

/// A fork that Claude Code left no word of the session before says nothing where no name was ever kept here, or only one kept for another key than the one at hand.
#[test]
fn one_plugin_a_harness_21_a_moved_conversation_is_told_of_a_join_only_where_a_name_is_kept_for_the_key_at_hand()
 {
    let goes_on = one_line(&[TOLD_THAT_THE_CONVERSATION_GOES_ON]);
    let never_joined = None;
    for (joined_with, at_hand, told) in [
        (never_joined, None, ""),
        (never_joined, Some(SECRET_DIGITS), ""),
        (Some(None), Some(SECRET_DIGITS), ""),
        (Some(Some(SECRET_DIGITS)), None, ""),
        (Some(Some(SECRET_DIGITS)), Some(ANOTHER_KEYS_DIGITS), ""),
        (Some(Some(SECRET_DIGITS)), Some(SECRET_DIGITS), &goes_on),
        (Some(None), None, &goes_on),
    ] {
        let mut machine = PluginMachine::new().unwrap();
        if let Some(key) = joined_with {
            machine.claude_code = ClaudeCode::AnotherProcess;
            machine.hands_the_key(key);
            machine.joined_as(SESSION, "anna").unwrap();
            machine.claude_code = ClaudeCode::ThisProcess;
        }
        machine.hands_the_key(at_hand);

        assert_eq!(
            machine
                .told_at_the_start_of(CLEARED_SESSION, "fork")
                .unwrap(),
            told,
            "joined with a key: {:?}, at hand: {:?}",
            joined_with.map(|key| key.is_some()),
            at_hand.is_some()
        );
    }
}

impl PluginMachine {
    /// Keeps for the session what an earlier Claude Code kept of its member.
    fn keeps_as_the_name_of(&self, session: &str, kept: &str) -> io::Result<()> {
        let names = self.plugin_data().join("names");
        fs::create_dir_all(&names)?;
        fs::write(names.join(session), kept)
    }

    fn record_of_the_session(&self, session: &str) -> Option<String> {
        fs::read_to_string(self.plugin_data().join("names").join(session)).ok()
    }
}

/// A name kept without a network, or in the one that the person names, is asked for beside a mute server that was given none.
#[test]
fn the_server_says_as_whom_12_a_resume_beside_a_mute_unnamed_server_asks_for_a_join_where_no_other_network_was_kept()
 {
    for (kept, network_named) in [
        ("anna\n", None),
        ("anna\nnetwork-team\n", Some(NETWORK_OF_THE_SESSION)),
    ] {
        let mut machine = PluginMachine::new().unwrap();
        machine.keeps_as_the_name_of(SESSION, kept).unwrap();
        machine.persons_variables = network_named
            .map(|network| (Variable::Network.name(), network.into()))
            .into_iter()
            .collect();
        machine.arguments_of_the_server_of(FOURTH_SESSION).unwrap();
        machine.its_server_says("").unwrap();

        assert_eq!(
            machine.told_at_the_start_of(SESSION, "resume").unwrap(),
            told_to_join_as("anna"),
            "{kept:?} {network_named:?}"
        );
    }
}

/// A conversation whose name its server was refused is told so by the hook where no bridge can be, and nothing where no server is noted.
#[test]
fn the_server_says_as_whom_12_a_resume_tells_of_a_refused_name_where_no_bridge_can_and_waits_for_no_server()
 {
    let refused_without_a_socket = PluginMachine {
        has_a_messaging_socket: false,
        ..PluginMachine::new().unwrap()
    };
    let without_a_server = PluginMachine::new().unwrap();
    for machine in [&refused_without_a_socket, &without_a_server] {
        machine.keeps_as_the_name_of(SESSION, "anna\n").unwrap();
    }
    refused_without_a_socket
        .arguments_of_the_server_of(SESSION)
        .unwrap();
    refused_without_a_socket
        .its_server_says(&said_by_a_refused_server(REFUSAL_OF_A_NAME))
        .unwrap();

    assert_eq!(
        [&refused_without_a_socket, &without_a_server]
            .map(|machine| machine.told_at_the_start_of(SESSION, "resume").unwrap()),
        [
            one_line(&[TOLD_WHY_NONE_APPEARS]) + &one_line(&[REFUSAL_OF_A_NAME]),
            String::new()
        ]
    );
}

/// Where no server starts, a resumed member's session is told why and nothing else, whether the plugin has noted yet that none runs or not.
#[test]
fn one_plugin_a_harness_21_a_resume_is_told_why_no_server_starts_and_nothing_else() {
    for programs in [Programs::WithoutTheCard, Programs::WithoutTheKeeper] {
        for is_noted in [false, true] {
            let mut machine = PluginMachine::new().unwrap();
            machine.claude_code = ClaudeCode::AnotherProcess;
            machine.joined_as(SESSION, "anna").unwrap();
            machine.claude_code = ClaudeCode::ThisProcess;
            machine.has_a_messaging_socket = false;
            machine.install(programs).unwrap();
            if is_noted {
                machine.why_no_server_starts_for(SESSION).unwrap();
            }

            assert_eq!(
                machine.told_at_the_start_of(SESSION, "resume").unwrap(),
                machine.told_why_no_server_starts_beside(programs),
                "{programs:?}, noted: {is_noted}"
            );
        }
    }
}

/// The programs beside which the plugin starts no server, each lacking something else.
const PROGRAMS_THAT_START_NO_SERVER: [Programs; 5] = [
    Programs::Older,
    Programs::WithoutHandedKeys,
    Programs::WithoutTheCard,
    Programs::WithoutTheKeeper,
    Programs::Absent,
];

impl PluginMachine {
    /// What is told inside one Claude Code, which anna's session began in, at a start, as that session goes on in another, as it is forked, after its compaction and after its clear.
    fn told_from_a_start_to_a_clear(&self) -> io::Result<[String; 5]> {
        Ok([
            self.told_at_the_start_of(OTHER_SESSION, NEW_SESSION)?,
            self.switched((SESSION, "resume"), (OTHER_SESSION, "resume"))?,
            self.switched((SESSION, "resume"), (FOURTH_SESSION, "fork"))?,
            self.told_at_the_start_of(SESSION, "compact")?,
            self.switched((SESSION, "clear"), (CLEARED_SESSION, "clear"))?,
        ])
    }
}

/// Once the programs came that a refused server lacked, no server runs yet: the session is told nothing at any moment until the server is started anew, and from then on as beside any server.
#[test]
fn one_plugin_a_harness_21_once_the_programs_came_a_session_is_told_nothing_until_a_reconnect() {
    for lacking in PROGRAMS_THAT_START_NO_SERVER {
        for socket in SOCKETS {
            let mut machine = PluginMachine::new().unwrap();
            machine.has_a_messaging_socket = matches!(socket, Socket::Given);
            machine.joined_as(SESSION, "anna").unwrap();
            machine.install(lacking).unwrap();
            machine.why_no_server_starts_for(SESSION).unwrap().unwrap();
            machine.install(Programs::OfThisPlugin).unwrap();

            let before_a_reconnect = machine.told_from_a_start_to_a_clear().unwrap();
            machine.arguments_of_the_server_of(CLEARED_SESSION).unwrap();
            let after_it = machine
                .told_at_the_start_of(CLEARED_SESSION, "compact")
                .unwrap();

            assert_eq!(
                before_a_reconnect,
                [const { String::new() }; 5],
                "{lacking:?} {socket:?}"
            );
            assert_eq!(
                after_it,
                match socket {
                    Socket::Given => one_line(&TOLD_AT_A_COMPACTION_BESIDE_ITS_OWN_SERVER),
                    Socket::Withheld => one_line(&[
                        TOLD_WHAT_A_COMPACTION_LOST,
                        TOLD_HOW_TO_ANSWER_WHAT_INBOX_GIVES,
                        TOLD_WHY_NONE_APPEARS,
                    ]),
                },
                "{lacking:?} {socket:?}"
            );
        }
    }
}

/// A server that runs goes before what lies on the disk: where the programs there would start none, each start says so, and the session is told all else as before, but beside a missing `estafette`.
#[test]
fn one_plugin_a_harness_21_a_running_server_goes_before_programs_that_would_start_none() {
    for lacking in PROGRAMS_THAT_START_NO_SERVER {
        for socket in SOCKETS {
            let mut machine = PluginMachine::new().unwrap();
            machine.has_a_messaging_socket = matches!(socket, Socket::Given);
            machine.joined_as(SESSION, "anna").unwrap();
            machine.install(lacking).unwrap();
            let why = machine.told_why_no_server_starts_beside(lacking);
            let (none_appears, after_a_compaction, after_a_clear) = match socket {
                Socket::Given => (
                    String::new(),
                    one_line(&TOLD_AT_A_COMPACTION_BESIDE_ITS_OWN_SERVER),
                    one_line(&SHOWN_AND_ANSWERED),
                ),
                Socket::Withheld => (
                    one_line(&[TOLD_WHY_NONE_APPEARS]),
                    one_line(&[
                        TOLD_WHAT_A_COMPACTION_LOST,
                        TOLD_HOW_TO_ANSWER_WHAT_INBOX_GIVES,
                        TOLD_WHY_NONE_APPEARS,
                    ]),
                    one_line(&[TOLD_WHY_NONE_APPEARS, TOLD_HOW_TO_ANSWER_WHAT_INBOX_GIVES]),
                ),
            };
            let of_annas_server = told_of_a_server_that_speaks_as("anna");

            assert_eq!(
                machine.told_from_a_start_to_a_clear().unwrap(),
                if matches!(lacking, Programs::Absent) {
                    [why.clone(), why.clone(), why, String::new(), String::new()]
                } else {
                    [
                        format!("{none_appears}{why}"),
                        format!("{none_appears}{why}{of_annas_server}"),
                        format!("{none_appears}{why}{of_annas_server}"),
                        after_a_compaction,
                        after_a_clear,
                    ]
                },
                "{lacking:?} {socket:?}"
            );
        }
    }
}

/// A `join` that a running server answers is told as before, the sentence on the kept card with it, though the programs on the disk would start none, but beside a missing `estafette`.
#[test]
fn one_plugin_a_harness_21_a_join_on_a_running_server_is_told_as_before_whatever_the_disk_holds() {
    for lacking in PROGRAMS_THAT_START_NO_SERVER {
        let (machine, annas) =
            PluginMachine::with_annas_card_kept_and_another_session_started(ANNAS_CARD_PATH)
                .unwrap();
        machine.install(lacking).unwrap();

        assert_eq!(
            machine.joined_as(OTHER_SESSION, "anna").unwrap(),
            if matches!(lacking, Programs::Absent) {
                String::new()
            } else {
                beside_a_join_whose_card_is_not_shown(&annas)
            },
            "{lacking:?}"
        );
    }
}

/// Each moment that comes without a server, whichever ran before and with a socket or none, of a conversation that is handed a key beside a program of 0.4.0.
#[test]
fn one_plugin_a_harness_21_beside_a_program_that_ignores_the_handed_key_a_session_is_asked_to_join_nowhere()
 {
    let of_a_card_file = KeptName::KeptByACardFileAndAKeyAtHand;
    let moments = [
        (Moment::StartsNew, KeptName::Unkept),
        (Moment::Resumed, of_a_card_file),
        (Moment::Forked, of_a_card_file),
        (Moment::Cleared, of_a_card_file),
        (Moment::Compacted, of_a_card_file),
    ];
    let situations = moments.into_iter().flat_map(|(moment, name)| {
        SERVERS.into_iter().flat_map(move |server| {
            SOCKETS.into_iter().map(move |socket| Situation {
                moment,
                programs: Programs::WithoutHandedKeys,
                server,
                socket,
                name,
            })
        })
    });

    assert_eq!(
        read_otherwise_than_the_list_says_in(situations).unwrap(),
        Vec::<String>::new()
    );
}

/// The plugin of this version beside the released 0.4.0 says that the handed key is ignored, and asks for no join that would make a second member.
#[test]
fn one_plugin_a_harness_21_a_handed_key_that_the_program_ignores_is_told_of_and_no_join_is_asked_for()
 {
    let mut machine = PluginMachine::new().unwrap();
    machine.hands_the_key(Some(SECRET_DIGITS));
    machine.claude_code = ClaudeCode::AnotherProcess;
    let annas = machine.standing_card(ANNAS_CARD_PATH).unwrap();
    machine
        .joined_with_card(SESSION, ANNAS_NAME, &annas)
        .unwrap();
    machine.claude_code = ClaudeCode::ThisProcess;
    install_program(&machine.fixture, ESTAFETTE_PROGRAM, ESTAFETTE_0_4_0).unwrap();
    machine.why_no_server_starts_for(FOURTH_SESSION).unwrap();

    let told = [
        machine.told_at_the_start_of(OTHER_SESSION, NEW_SESSION),
        machine.told_at_the_start_of(CLEARED_SESSION, "fork"),
        machine.told_at_the_start_of(SESSION, "resume"),
    ]
    .map(Result::unwrap);

    assert_eq!(told, [A_PROGRAM_THAT_IGNORES_THE_KEY_IS_TOLD_OF; 3]);
}

/// Adds its arguments to a file in the home directory, a line a start, and says there whether it has the variable that hands a key.
const ESTAFETTE_THAT_TELLS_WHETHER_A_KEY_CAME: &str = r#"#!/bin/sh
[ "$*" != "help mcp" ] || exec printf '      --keeper <PATH>\n          unless `ESTAFETTE_KEY` hands the key\n'
printf '%s\n' "$*${ESTAFETTE_KEY+ with a key}" >>"$HOME/estafette-arguments"
"#;

/// Blanks alone in the variable hand over no key: a program that would ignore one is told of by its age alone, and a server is given no variable.
#[test]
fn a_key_is_handed_in_point_1_blanks_alone_are_no_key_that_a_program_could_ignore() {
    for blanks in ["", " ", " \n\t"] {
        let mut machine = PluginMachine::new().unwrap();
        machine.joined_as(SESSION, ANNAS_NAME).unwrap();
        machine.hands_the_key(Some(blanks));
        install_program(&machine.fixture, ESTAFETTE_PROGRAM, ESTAFETTE_0_4_0).unwrap();

        assert_eq!(
            machine
                .why_no_server_starts_for(SESSION)
                .unwrap()
                .as_deref(),
            Some(AN_OLDER_PROGRAM_IS_TOLD_OF),
            "{blanks:?}"
        );
        assert_eq!(
            [NEW_SESSION, "resume", "fork", "compact"]
                .map(|source| machine.told_at_the_start_of(SESSION, source).unwrap()),
            [AN_OLDER_PROGRAM_IS_TOLD_OF; 4],
            "{blanks:?}"
        );

        install_program(
            &machine.fixture,
            ESTAFETTE_PROGRAM,
            ESTAFETTE_THAT_TELLS_WHETHER_A_KEY_CAME,
        )
        .unwrap();
        assert_eq!(
            machine.arguments_of_the_server_of(SESSION).unwrap(),
            "mcp --name anna\n",
            "{blanks:?}"
        );
    }
}

/// The help of the program built beside this plugin names the variable that hands a key.
#[test]
fn one_plugin_a_harness_21_the_program_built_beside_this_plugin_takes_a_handed_key_untold() {
    let mut machine = PluginMachine::with_the_built_program().unwrap();
    let key = machine.made_key().unwrap();
    machine.hands_the_key(Some(&key));

    assert_eq!(
        machine.told_at_the_start_of(SESSION, NEW_SESSION).unwrap(),
        ""
    );
}

/// A Claude Code that comes after another of the same id in the same start of the machine finds none of its notes, so a fork before the server's note is told that it has not joined.
#[test]
fn one_plugin_a_harness_21_a_fork_is_told_it_has_not_joined_though_an_earlier_claude_code_of_the_same_id_did()
 {
    for starts_told_by in [StartsToldBy::AStatusFile, StartsToldBy::Ps] {
        let mut machine = PluginMachine::new().unwrap();
        machine.starts_told_by = starts_told_by;
        machine.joined_as(SESSION, "anna").unwrap();

        machine.claude_code = ClaudeCode::StartedApartWithTheSameId;

        assert_eq!(
            machine
                .told_at_the_start_of(CLEARED_SESSION, "fork")
                .unwrap(),
            one_line(&[TOLD_THAT_THE_CONVERSATION_GOES_ON]),
            "{starts_told_by:?}"
        );
    }
}

/// The note of an earlier Claude Code of the same id, whose server was given no name, is not taken for the one that is still to come.
#[test]
fn one_plugin_a_harness_21_a_resume_is_told_nothing_of_the_server_of_an_earlier_claude_code_of_the_same_id()
 {
    for starts_told_by in [StartsToldBy::AStatusFile, StartsToldBy::Ps] {
        let mut machine = PluginMachine::new().unwrap();
        machine.starts_told_by = starts_told_by;
        machine.claude_code = ClaudeCode::AnotherProcess;
        machine.joined_as(SESSION, "anna").unwrap();
        machine.claude_code = ClaudeCode::ThisProcess;
        machine.arguments_of_the_server_of(FOURTH_SESSION).unwrap();
        machine.claude_code = ClaudeCode::StartedApartWithTheSameId;

        assert_eq!(
            machine.told_at_the_start_of(SESSION, "resume").unwrap(),
            "",
            "{starts_told_by:?}"
        );
    }
}

/// Where the program ignores the handed key, no server that would join by a card of the kept name is started; after a clear and a compaction the session is told again why it is not to join.
#[test]
fn one_plugin_a_harness_21_beside_an_ignored_key_no_server_starts_and_the_session_is_told_again_after_it_lost_its_context()
 {
    let mut machine = PluginMachine::new().unwrap();
    machine.hands_the_key(Some(SECRET_DIGITS));
    machine.joined_as(SESSION, ANNAS_NAME).unwrap();
    install_program(&machine.fixture, ESTAFETTE_PROGRAM, ESTAFETTE_0_4_0).unwrap();

    assert_eq!(
        machine
            .why_no_server_starts_for(SESSION)
            .unwrap()
            .as_deref(),
        Some(A_PROGRAM_THAT_IGNORES_THE_KEY_IS_TOLD_OF)
    );
    assert_eq!(
        [
            machine.told_at_the_start_of(SESSION, "compact"),
            machine.switched((SESSION, "clear"), (CLEARED_SESSION, "clear")),
        ]
        .map(Result::unwrap),
        [
            A_PROGRAM_THAT_IGNORES_THE_KEY_IS_TOLD_OF,
            A_PROGRAM_THAT_IGNORES_THE_KEY_IS_TOLD_OF,
        ]
    );
}

/// The inbox socket of a server as this test process listens on it.
fn listening_as_a_server(fixture: &Fixture) -> io::Result<UnixListener> {
    let directory = runtime_directory_of(fixture)?;
    if !directory.exists() {
        fs::create_dir(&directory)?;
        fs::set_permissions(
            &directory,
            fs::Permissions::from_mode(PRIVATE_DIRECTORY_MODE),
        )?;
    }
    UnixListener::bind(directory.join(format!("{}.{INBOX_SOCKET_EXTENSION}", std::process::id())))
}

/// Has this test process answer each client of a server's inbox socket with one line and close.
fn answering_as_a_server(fixture: &Fixture, line: &'static str) -> io::Result<()> {
    let listener = listening_as_a_server(fixture)?;
    thread::spawn(move || {
        for mut client in listener.incoming().map_while(Result::ok) {
            let mut asked = String::new();
            let read = io::BufReader::new(&client).read_line(&mut asked);
            if read.is_err()
                || asked != "{\"whose\":true}\n"
                || client.write_all(line.as_bytes()).is_err()
            {
                return;
            }
        }
    });
    Ok(())
}

/// What the bridge prints and says as it is asked whose the server of the process id is, and how it ends.
fn told_whose_is(process_id: u32, fixture: &Fixture) -> io::Result<(Option<i32>, String, String)> {
    let ended = fixture
        .bridge()
        .args(["whose", &process_id.to_string()])
        .output_within(COMMAND_ENDS_WITHIN)?;
    Ok((
        ended.status.code(),
        String::from_utf8_lossy(&ended.stdout).into_owned(),
        String::from_utf8_lossy(&ended.stderr).into_owned(),
    ))
}

/// Point 10: what a server's socket says is printed a line for each thing, which a shell reads without a parser.
#[test]
fn the_server_says_as_whom_10_the_bridge_prints_whose_a_server_is_a_line_for_each_thing() {
    for (said, printed) in [
        (
            "{\"mark\":\"m\",\"name\":\"anna\",\"known_as\":\"anna-2\",\"network\":\"local\"}\n",
            "joined anna\nnetwork local\nattached yes\n",
        ),
        (
            "{\"name\":\"anna\",\"attached\":false}\n",
            "joined anna\nattached no\n",
        ),
        (
            "{\"joining\":\"ben\",\"network\":\"local\"}\n",
            "joining ben\nnetwork local\nattached yes\n",
        ),
        (
            "{\"not_joined\":\"Join first, with the name you were given.\",\"network\":\"local\",\"attached\":false}\n",
            "waiting Join first, with the name you were given.\nnetwork local\nattached no\n",
        ),
        (
            "{\"not_joined\":\"ben is in use.\\nStart anew.\"}\n",
            "kept-out ben is in use. Start anew.\nattached yes\n",
        ),
    ] {
        let fixture = Fixture::new().unwrap();
        answering_as_a_server(&fixture, said).unwrap();

        assert_eq!(
            told_whose_is(std::process::id(), &fixture).unwrap(),
            (Some(0), printed.to_owned(), String::new()),
            "{said}"
        );
    }
}

/// Point 10: a server that gives no answer is told of on standard error alone, so that a script reads nothing.
#[test]
fn the_server_says_as_whom_10_a_server_that_does_not_say_whose_it_is_is_no_answer() {
    let mute = Fixture::new().unwrap();
    answering_as_a_server(&mute, "").unwrap();
    let absent = Fixture::new().unwrap();
    answering_as_a_server(&absent, "").unwrap();
    let nobodys_process_id = {
        let harness = live_harness(&absent).unwrap();
        harness.id()
    };

    for (fixture, process_id, why) in [
        (
            &mute,
            std::process::id(),
            "closed without saying whose the server is",
        ),
        (
            &absent,
            nobodys_process_id,
            "cannot connect to the inbox socket",
        ),
    ] {
        let (status, printed, said) = told_whose_is(process_id, fixture).unwrap();

        assert_eq!((status, printed.as_str()), (Some(1), ""), "{said}");
        assert!(said.contains(why), "{said}");
    }
}

/// Decision 4a: the network that a session joined in is handed to its next server under the key it joined with, unless the person's environment says which network to serve, and the name goes into no other network that it names.
#[test]
fn the_server_says_as_whom_4a_the_network_joined_in_goes_with_the_name_unless_the_person_names_one()
{
    let network = Variable::Network.name();
    let mark = |variable: &'static str, text: &str| vec![(variable, OsString::from(text))];
    for (persons, session, given) in [
        (Vec::new(), SESSION, "mcp --name anna in team\n"),
        (Vec::new(), CLEARED_SESSION, "mcp --name anna in team\n"),
        (Vec::new(), OTHER_SESSION, "mcp in none\n"),
        (mark(network, "work"), SESSION, "mcp in work\n"),
        (mark(network, "team"), SESSION, "mcp --name anna in team\n"),
        (
            mark(INVITATION_VARIABLE, "an invitation"),
            SESSION,
            "mcp in none\n",
        ),
        (
            mark(Variable::MemberKey.name(), SECRET_DIGITS),
            SESSION,
            "mcp in none\n",
        ),
    ] {
        let mut machine = PluginMachine::new().unwrap();
        machine.arguments_of_the_server_of(SESSION).unwrap();
        machine
            .its_server_says("joined anna\nnetwork team\nattached yes\n")
            .unwrap();
        machine.joined_as(SESSION, "anna").unwrap();
        machine
            .switched((SESSION, "clear"), (CLEARED_SESSION, "clear"))
            .unwrap();
        install_program(
            &machine.fixture,
            ESTAFETTE_PROGRAM,
            ESTAFETTE_THAT_TELLS_ITS_NETWORK,
        )
        .unwrap();
        machine.persons_variables = persons;

        assert_eq!(
            machine.arguments_of_the_server_of(session).unwrap(),
            given,
            "{session} {:?}",
            machine
                .persons_variables
                .first()
                .map(|(variable, _)| variable)
        );
    }
}

/// The file in the home directory that holds which network each invitation leads to, a line for each, with the mark of that network where the program tells one.
const NETWORKS_OF_INVITATIONS_FILE: &str = "networks-of-invitations";
/// What stands in the place of the network of a server that is told of two.
const REFUSED_SINCE_TWO_ARE_NAMED: &str = "no network, since two are named";
/// Tells the mark of the network in the invitation at hand, or fails where it knows none, and adds the arguments of every other start to a file in the home directory, a line a start, and says there which network it is in: beside a keeper the one that the environment names, by an invitation where it knows its network, or none where it names two, as the program refuses them, and without a keeper that of the invitation alone.
const ESTAFETTE_THAT_TELLS_ITS_NETWORK: &str = r#"#!/bin/sh
[ "$*" != "help mcp" ] || exec printf '      --keeper <PATH>\n          unless `ESTAFETTE_KEY` hands the key\n'
invited= mark=
[ ! -f "$HOME/networks-of-invitations" ] || while read -r invitation network network_mark; do
  [ "$invitation" != "${ESTAFETTE_INVITATION:-}" ] || invited=$network mark=$network_mark
done <"$HOME/networks-of-invitations"
if [ "$*" = show-network-mark ]; then
  [ -n "$mark" ] && exec printf '%s\n' "$mark"
  exit 2
fi
named=
case " $* " in *' --keeper '*) named=${ESTAFETTE_NETWORK:-} ;; esac
network=${named:-${invited:-none}}
[ "$network" = "${invited:-$network}" ] || network='no network, since two are named'
printf '%s\n' "$* in $network" >>"$HOME/estafette-arguments"
"#;
const TEAM_NETWORK: &str = "team";
/// What is given for the invitation where the sentence to follow speaks of none.
const NO_INVITATION: &str = "";

impl PluginMachine {
    /// A machine as `with_the_built_program` gives it, on which ben has a card of the network `local`.
    fn with_a_card_of_ben() -> io::Result<Self> {
        let machine = Self::with_the_built_program()?;
        machine.fixture.type_to_the_keeper(&["create", BENS_NAME])?;
        Ok(machine)
    }

    /// Has the agent of the session call `join` as ben on the server and tells the plugin the answer.
    fn told_as_ben_joins_on(
        &self,
        session: &str,
        server: &mut Member,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let asked = json!({"name": BENS_NAME});
        let answer = server.call("join", &asked)?;
        if !call_succeeded(&answer) {
            return Err(answer.to_string().into());
        }
        Ok(self.joined(session, &asked.to_string(), &answer.to_string())?)
    }
}

/// Decision 4a, with the real programs: a session of the only network `team` comes back there though `local` was made meanwhile, and joins nothing else once `team` is gone, which it is told.
#[test]
fn the_server_says_as_whom_4a_a_session_of_the_network_team_comes_back_there_beside_local_or_not_at_all()
 {
    let mut machine = PluginMachine::with_the_built_program().unwrap();
    let networks = config_directory_of(&machine.fixture).join("networks");
    let away = machine.fixture.root.join("networks-away");
    fs::rename(&networks, &away).unwrap();
    machine
        .fixture
        .type_to_the_keeper(&["network", "create", TEAM_NETWORK])
        .unwrap();
    machine
        .fixture
        .type_to_the_keeper(&["create", BENS_NAME])
        .unwrap();
    let mut server = machine.server_of(SESSION).unwrap();
    machine.told_as_ben_joins_on(SESSION, &mut server).unwrap();
    machine
        .fixture
        .type_to_the_keeper(&["network", "create", LOCAL_NETWORK])
        .unwrap();
    drop(server);

    let mut taken_up = machine.server_of(SESSION).unwrap();
    let who_is_here = taken_up.call(PEERS_TOOL, &json!({})).unwrap();
    let (_, process_id) = machine.noted_server().unwrap();
    let whose = told_whose_is(process_id.parse().unwrap(), &machine.fixture).unwrap();
    drop(taken_up);
    fs::rename(&networks, machine.fixture.root.join("networks-gone")).unwrap();
    machine
        .fixture
        .type_to_the_keeper(&["network", "create", LOCAL_NETWORK])
        .unwrap();
    machine.claude_code = ClaudeCode::ThisProcess;
    let mut without_team = machine.server_of(SESSION).unwrap();
    let nobody_is_here = without_team.call(PEERS_TOOL, &json!({})).unwrap();
    let told = machine.told_at_the_start_of(SESSION, "compact").unwrap();

    assert_eq!(who_is_here["you"], BENS_NAME, "{who_is_here}");
    assert_eq!(
        whose.1, "joined ben\nnetwork team\nattached no\n",
        "{whose:?}"
    );
    assert!(!call_succeeded(&nobody_is_here), "{nobody_is_here}");
    assert!(told.contains("no network team here"), "{told}");
}

/// Shown before it ships: a server that no bridge follows is told of at the `join`, never with the word that messages appear, and so again after a bridge has ended, at a clear and at a compaction.
#[test]
fn the_server_says_as_whom_shown_1_a_joined_session_without_a_bridge_is_told_that_no_message_appears()
 {
    let machine = PluginMachine::with_a_card_of_ben().unwrap();
    let no_message_appears = machine.told_that_no_message_appears();
    let none_appears = [&*no_message_appears, TOLD_HOW_TO_ANSWER_WHAT_INBOX_GIVES];
    let traces = machine.fixture.traces_directory().unwrap();
    let _messaging_socket = UnixListener::bind(&machine.fixture.messaging_socket).unwrap();
    let mut server = machine.server_of(SESSION).unwrap();

    let at_the_join = machine.told_as_ben_joins_on(SESSION, &mut server).unwrap();
    let _turn = BRIDGE_TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let bridge = machine.fixture.spawn_bridge().unwrap();
    assert!(is_recorded_by_a_member(
        INBOX_CLIENT_CONNECTED_EVENT,
        &traces
    ));
    let beside_a_bridge = machine
        .switched((SESSION, "clear"), (CLEARED_SESSION, "clear"))
        .unwrap();
    drop(bridge);
    assert!(is_recorded_by_a_member("inbox.client_gone", &traces));
    let at_a_clear = machine
        .switched((CLEARED_SESSION, "clear"), (OTHER_SESSION, "clear"))
        .unwrap();
    let at_a_compaction = machine
        .told_at_the_start_of(OTHER_SESSION, "compact")
        .unwrap();

    assert_eq!(at_the_join, beside_an_answered_join(&none_appears));
    assert_eq!(beside_a_bridge, one_line(&SHOWN_AND_ANSWERED));
    assert_eq!(at_a_clear, one_line(&none_appears));
    assert_eq!(
        at_a_compaction,
        one_line(&[
            TOLD_WHAT_A_COMPACTION_LOST,
            TOLD_HOW_TO_ANSWER_WHAT_INBOX_GIVES,
            &no_message_appears,
        ])
    );
}

/// The sentence by which a hook of an answered `join` tells the agent something, out of the JSON that Claude Code reads.
fn told_beside_the_answer(printed: &str) -> Option<String> {
    serde_json::from_str::<Value>(printed)
        .ok()?
        .pointer("/hookSpecificOutput/additionalContext")?
        .as_str()
        .map(str::to_owned)
}

/// The doctor stands at the path where the plugin found the program, as a person's shell takes it, wherever the programs are installed.
#[test]
fn the_server_says_as_whom_9_the_doctor_is_named_by_the_path_at_which_the_plugin_found_it() {
    for (directory, in_a_shell) in [
        ("programs", None),
        ("my programs", Some("my programs")),
        (
            r#"anna's "own" \ programs"#,
            Some(r#"anna'\''s "own" \ programs"#),
        ),
    ] {
        let mut machine = PluginMachine::new().unwrap();
        let programs = machine.fixture.root.join(directory);
        fs::rename(installed_programs_of(&machine.fixture).unwrap(), &programs).unwrap();
        machine.persons_variables = vec![(
            Variable::SearchPath.name(),
            format!("{}:{SYSTEM_PROGRAMS_PATH}", programs.display()).into(),
        )];
        let nobody_takes_up = json!({"joined": "anna", "attached": false}).to_string();

        let at_the_join = machine
            .joined(SESSION, r#"{"name":"anna"}"#, &nobody_takes_up)
            .unwrap();
        machine
            .its_server_says(&said_by_a_member_nobody_takes_messages_up_for("anna"))
            .unwrap();
        let at_a_compaction = machine.told_at_the_start_of(SESSION, "compact").unwrap();

        let root = machine.fixture.root.display();
        let bridge = in_a_shell.map_or_else(
            || format!("{root}/{directory}/{BRIDGE_PROGRAM}"),
            |quoted| format!("'{root}/{quoted}/{BRIDGE_PROGRAM}'"),
        );
        let told = told_that_no_message_appears(&bridge);
        assert_eq!(
            told_beside_the_answer(&at_the_join),
            Some(format!("{told} {TOLD_HOW_TO_ANSWER_WHAT_INBOX_GIVES}")),
            "{at_the_join}"
        );
        assert_eq!(
            at_a_compaction,
            one_line(&[
                TOLD_WHAT_A_COMPACTION_LOST,
                TOLD_HOW_TO_ANSWER_WHAT_INBOX_GIVES,
                &told,
            ])
        );
        let typed = Command::new(SHELL)
            .args(["-c", &format!("{bridge} doctor")])
            .env_clear()
            .env(HOME, machine.home())
            .env("PATH", SYSTEM_PROGRAMS_PATH)
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();
        assert!(typed.status.success(), "{typed:?}");
        assert_eq!(
            fs::read_to_string(machine.home().join(BRIDGE_ARGUMENTS_FILE)).unwrap(),
            "doctor"
        );
    }
}

/// Longer than the 30 seconds for which a server asks at its start for a name in use.
const A_REFUSED_START_IS_TOLD_WITHIN: Duration = Duration::from_secs(90);

/// The texts among the lines written to a messaging socket that the model reads.
fn read_by_the_model_in(line: &str) -> Option<String> {
    serde_json::from_str::<Value>(line)
        .ok()?
        .pointer("/message/content")?
        .as_str()
        .map(str::to_owned)
}

/// Shown before it ships: a second window of one conversation is told once, when its server has asked for the name in vain, and a clear says the same.
#[test]
fn the_server_says_as_whom_shown_2_a_second_window_of_a_conversation_is_told_once_whose_name_it_lacks()
 {
    let mut machine = PluginMachine::with_a_card_of_ben().unwrap();
    let written = lines_written_to(UnixListener::bind(&machine.fixture.messaging_socket).unwrap());
    let mut first_window = machine.server_of(SESSION).unwrap();
    machine
        .told_as_ben_joins_on(SESSION, &mut first_window)
        .unwrap();
    machine.claude_code = ClaudeCode::AnotherProcess;
    let second_window = machine.server_of(SESSION).unwrap();
    let second_claude_code = second_window.process.id();
    machine.claude_code = ClaudeCode::OfProcess(second_claude_code);
    let at_the_start = machine.told_at_the_start_of(SESSION, "resume").unwrap();
    let _turn = BRIDGE_TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let _bridge = machine
        .fixture
        .started_bridge(
            machine
                .fixture
                .bridge()
                .args(["run", &second_claude_code.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        )
        .unwrap();

    let told = loop {
        let line = written
            .recv_timeout(A_REFUSED_START_IS_TOLD_WITHIN)
            .unwrap();
        if let Some(text) = read_by_the_model_in(&line) {
            break text;
        }
    };
    let at_a_clear = machine
        .switched((SESSION, "clear"), (CLEARED_SESSION, "clear"))
        .unwrap();

    assert_eq!(at_the_start, "");
    assert!(
        at_a_clear.starts_with("This session was started to join as ben and did not: "),
        "{at_a_clear}"
    );
    assert_eq!(at_a_clear.lines().count(), 1, "{at_a_clear}");
    assert!(
        told.contains(at_a_clear.trim_end()),
        "by the bridge: {told}; at the clear: {at_a_clear}"
    );
    assert_eq!(
        written
            .try_iter()
            .filter_map(|line| read_by_the_model_in(&line))
            .collect::<Vec<String>>(),
        Vec::<String>::new()
    );
}

/// Shown before it ships: the second anna is asked for as anna at her next start, and known as `anna-2` again.
#[test]
fn the_server_says_as_whom_shown_3_the_second_anna_comes_back_as_anna_known_as_anna_2() {
    const ANNA_OF_THE_OTHER_DIRECTORY: &str = "anna-elsewhere";
    let mut machine = PluginMachine::with_the_built_program().unwrap();
    let [cards, other_cards] = ["cards", "other-cards"].map(|name| machine.fixture.root.join(name));
    let card_of =
        |cards: &Path, name: &str| cards.join(LOCAL_NETWORK).join(name).with_extension("yaml");
    machine.fixture.variables = vec![(CARDS_DIRECTORY, cards.clone().into())];
    machine
        .fixture
        .type_to_the_keeper(&["create", ANNAS_NAME])
        .unwrap();
    let _first = machine.fixture.spawn_claimed_member(ANNAS_NAME).unwrap();
    machine.fixture.variables = vec![(CARDS_DIRECTORY, other_cards.clone().into())];
    machine
        .fixture
        .type_to_the_keeper(&["create", ANNAS_NAME])
        .unwrap();
    fs::copy(
        card_of(&cards, ANNAS_NAME),
        card_of(&other_cards, ANNA_OF_THE_OTHER_DIRECTORY),
    )
    .unwrap();
    machine
        .persons_variables
        .push((CARDS_DIRECTORY, other_cards.into()));
    let asked = json!({"name": ANNAS_NAME});
    let mut second = machine.server_of(SESSION).unwrap();
    let answer = second.call("join", &asked).unwrap();
    machine
        .joined(SESSION, &asked.to_string(), &answer.to_string())
        .unwrap();
    drop(second);

    let seen = machine.taken_up(SESSION).unwrap();

    assert_eq!(answer["joined"], "anna-2", "{answer}");
    assert_eq!(seen.words, server_words(ANNAS_NAME, None));
    assert_eq!(seen.who_is_here["you"], "anna-2", "{}", seen.who_is_here);
}

/// Shown before it ships: the bridge's looks count as no client, so none of them makes a joined session announce itself.
#[test]
fn the_server_says_as_whom_shown_4_a_hundred_looks_of_the_bridge_attach_nobody_to_a_joined_session()
{
    let machine = PluginMachine::with_a_card_of_ben().unwrap();
    let mut server = machine.server_of(SESSION).unwrap();
    machine.told_as_ben_joins_on(SESSION, &mut server).unwrap();
    let (_, process_id) = machine.noted_server().unwrap();
    let process_id = process_id.parse().unwrap();

    for look in 1..=100 {
        assert_eq!(
            told_whose_is(process_id, &machine.fixture).unwrap(),
            (
                Some(0),
                "joined ben\nnetwork local\nattached no\n".to_owned(),
                String::new()
            ),
            "look {look}"
        );
    }
    drop(server);

    let attached = events_lines_of(
        Program::Estafette,
        &machine.fixture.traces_directory().unwrap(),
    )
    .unwrap()
    .iter()
    .filter(|line| line.event == INBOX_CLIENT_CONNECTED_EVENT)
    .count();
    assert_eq!(attached, 0);
}

/// Shown before it ships: a `join` whose answer never reached the agent, cut by Escape, is known from the server at the session's end, so the name goes on with a cleared session and comes back in one resumed.
#[test]
fn the_server_says_as_whom_shown_5_a_session_whose_join_was_cut_by_escape_comes_back_under_its_name()
 {
    let machine = PluginMachine::with_a_card_of_ben().unwrap();
    machine
        .fixture
        .type_to_the_keeper(&["create", ANNAS_NAME])
        .unwrap();
    let mut anna = machine.fixture.spawn_claimed_member(ANNAS_NAME).unwrap();
    let mut server = machine.server_of(SESSION).unwrap();
    server.call("join", &json!({"name": BENS_NAME})).unwrap();

    let after_a_clear = machine
        .switched((SESSION, "clear"), (CLEARED_SESSION, "clear"))
        .unwrap();
    let began = Instant::now();
    while !anna
        .call(PEERS_TOOL, &json!({}))
        .unwrap()
        .to_string()
        .contains(BENS_NAME)
    {
        assert!(
            began.elapsed() < MEMBERS_MEET_WITHIN,
            "ben was not listed within {MEMBERS_MEET_WITHIN:?}"
        );
    }
    drop(server);
    let seen = machine.taken_up(CLEARED_SESSION).unwrap();

    assert_eq!(
        after_a_clear,
        one_line(&[
            &machine.told_that_no_message_appears(),
            TOLD_HOW_TO_ANSWER_WHAT_INBOX_GIVES
        ])
    );
    assert_eq!(seen.words, server_words(BENS_NAME, None));
    assert_eq!(seen.who_is_here["you"], BENS_NAME, "{}", seen.who_is_here);
}

/// A `join` cut by Escape is known from the server at a compaction and as its session is left, and nothing is written as Claude Code ends, where no server is there to ask.
#[test]
fn the_server_says_as_whom_5_a_join_cut_by_escape_is_kept_at_a_compaction_and_as_its_session_is_left()
 {
    for (moment, reason) in [
        (SESSION_START, "compact"),
        ("SessionEnd", "clear"),
        ("SessionEnd", "resume"),
    ] {
        let machine = PluginMachine::new().unwrap();
        machine.arguments_of_the_server_of(SESSION).unwrap();
        machine
            .its_server_says(&said_by_a_member(BENS_NAME))
            .unwrap();

        machine
            .told_on(
                SESSION,
                (moment, reason),
                &format!(r#""reason":"{reason}""#),
            )
            .unwrap();

        assert_eq!(
            machine.arguments_of_the_server_of(SESSION).unwrap(),
            "mcp --name ben\n",
            "{moment} {reason}"
        );
    }
    for exit in [
        "logout",
        "prompt_input_exit",
        "bypass_permissions_disabled",
        "other",
    ] {
        let fixture = Fixture::new().unwrap();
        assert!(
            plugin_hooks(&fixture, "SessionEnd", exit)
                .unwrap()
                .is_empty(),
            "{exit}"
        );
    }
}

/// A resumed session whose server was given its name and network is told of by the bridge, so its hook asks for nothing that it would throw away.
#[test]
fn the_server_says_as_whom_12_no_server_is_asked_at_a_resume_that_the_bridge_tells_the_outcome_of()
{
    const ASKED_FILE: &str = "bridge-was-asked";
    let machine = PluginMachine::new().unwrap();
    machine
        .keeps_as_the_name_of(
            SESSION,
            &format!("anna\nnetwork-{NETWORK_OF_THE_SESSION}\n"),
        )
        .unwrap();
    machine.arguments_of_the_server_of(SESSION).unwrap();
    install_program(
        &machine.fixture,
        BRIDGE_PROGRAM,
        &format!("#!/bin/sh\n[ \"$1\" != whose ] || echo asked >\"$HOME/{ASKED_FILE}\"\n"),
    )
    .unwrap();

    machine.told_at_the_start_of(SESSION, "resume").unwrap();

    assert!(!machine.home().join(ASKED_FILE).exists());
}

/// Decision 4a, with the real programs: ben of `team`, taken up where the person names `local`, does not become ben of `local`, is told why, and is ben of `team` again once Claude Code is started as he was told.
#[test]
fn the_server_says_as_whom_4a_ben_of_team_does_not_become_ben_of_the_network_that_his_person_names()
{
    let mut machine = PluginMachine::with_a_card_of_ben().unwrap();
    let of_team = (Variable::Network.name(), TEAM_NETWORK.into());
    machine.fixture.variables.push(of_team);
    for typed in [
        &["network", "create", TEAM_NETWORK][..],
        &["create", BENS_NAME],
    ] {
        machine.fixture.type_to_the_keeper(typed).unwrap();
    }
    machine.fixture.variables.clear();
    machine
        .keeps_as_the_name_of(SESSION, &format!("{BENS_NAME}\nnetwork-{TEAM_NETWORK}\n"))
        .unwrap();
    machine
        .persons_variables
        .push((Variable::Network.name(), LOCAL_NETWORK.into()));

    let led_elsewhere = machine.taken_up(SESSION).unwrap();
    machine
        .is_started_as_told(&led_elsewhere.told, NO_INVITATION)
        .unwrap();
    let mut started_as_told = machine.server_of(SESSION).unwrap();
    let who_is_here = started_as_told.call(PEERS_TOOL, &json!({})).unwrap();
    let (_, process_id) = machine.noted_server().unwrap();
    let whose = told_whose_is(process_id.parse().unwrap(), &machine.fixture).unwrap();

    assert_eq!(who_is_here["you"], BENS_NAME, "{who_is_here}");
    assert_eq!(
        whose.1, "joined ben\nnetwork team\nattached no\n",
        "{whose:?}"
    );
    assert_taken_up_as_nobody(
        &led_elsewhere,
        "This conversation was `ben` in the network `team`, and `ESTAFETTE_NETWORK` leads this Claude Code to the network `local`, where `ben` is another member; call `join` or `send` here only if the user wants you to be that one; else ask the user to start Claude Code with `ESTAFETTE_NETWORK` set to `team` and without `ESTAFETTE_INVITATION`; after a `join` here this conversation stays in the network it joins.",
    );
}

/// Decision 4a, with the real programs: a session that came to the network `lab` by an invitation, with that name beside it, on a machine that keeps no file of it, is led back by that invitation and not by the name, which no keeper here knows.
#[test]
fn the_server_says_as_whom_4a_a_member_that_came_by_an_invitation_beside_its_network_comes_back_by_it()
 {
    let mut machine = PluginMachine::with_the_built_program().unwrap();
    let cards_of_the_owner = machine.fixture.root.join("cards-of-the-owner");
    let invitation = invitation_with_a_card_in(&cards_of_the_owner).unwrap();
    let key = machine.made_key().unwrap();
    machine.hands_the_key(Some(&key));
    machine.persons_variables.extend([
        (Variable::Network.name(), NETWORK.into()),
        (INVITATION_VARIABLE, invitation.trim_end().into()),
    ]);
    machine.joins(SESSION, &json!({"name": BENS_NAME})).unwrap();
    machine.hands_the_key(Some(&key));
    machine
        .persons_variables
        .push((Variable::Network.name(), LOCAL_NETWORK.into()));

    let led_elsewhere = machine.taken_up(SESSION).unwrap();
    machine
        .is_started_as_told(&led_elsewhere.told, invitation.trim_end())
        .unwrap();
    let mut started_as_told = machine.server_of(SESSION).unwrap();
    let who_is_here = started_as_told.call(PEERS_TOOL, &json!({})).unwrap();
    let of_its_network = started_as_told
        .call("join", &json!({"name": BENS_NAME}))
        .unwrap();

    assert_eq!(who_is_here["you"], BENS_NAME, "{who_is_here}");
    assert!(
        of_its_network["note"]
            .to_string()
            .contains("no host of this network answers"),
        "{of_its_network}"
    );
    assert_taken_up_as_nobody(
        &led_elsewhere,
        "This conversation was `ben` in the network of an earlier `ESTAFETTE_INVITATION`, and `ESTAFETTE_NETWORK` leads this Claude Code to the network `local`, where `ben` may be another member; call `join` or `send` here only if the user wants you to be that one; else ask the user to start Claude Code with that invitation again and without `ESTAFETTE_NETWORK`; after a `join` here this conversation stays in the network it joins.",
    );
}

/// What ben of `local` is told where an invitation at hand is all that his server goes by.
const BEN_OF_LOCAL_IS_LED_BY_AN_INVITATION: &str = "This conversation was `ben` in the network `local`, and the shell of this Claude Code now holds an `ESTAFETTE_INVITATION` that may lead to another network, where `ben` may be another member; call `join` or `send` here only if the user wants you to be that one; else ask the user to start Claude Code with `ESTAFETTE_NETWORK` set to `local` and without `ESTAFETTE_INVITATION`; after a `join` here this conversation stays in the network it joins.";

/// Decision 4a, with the real programs: a server that was started without a keeper goes by its invitation to `lab` as long as it runs, so ben of `local` is told so after a `/clear` though a keeper came meanwhile, and once he joins there nonetheless, no record calls him ben of `local`.
#[test]
fn the_server_says_as_whom_4a_ben_of_local_is_not_sent_to_lab_by_a_keeper_that_came_since_the_start()
 {
    let mut machine = PluginMachine::with_the_built_program().unwrap();
    let cards_of_the_owner = machine.fixture.root.join("cards-of-the-owner");
    let invitation = invitation_with_a_card_in(&cards_of_the_owner).unwrap();
    let key = machine.made_key().unwrap();
    machine.hands_the_key(Some(&key));
    machine
        .persons_variables
        .push((Variable::Network.name(), LOCAL_NETWORK.into()));
    machine.joins(SESSION, &json!({"name": BENS_NAME})).unwrap();
    let kept = machine.record_of_the_session(SESSION).unwrap();
    machine
        .persons_variables
        .push((INVITATION_VARIABLE, invitation.trim_end().into()));
    machine.has_no(KEEPER_PROGRAM).unwrap();
    let mut server = machine.server_of(SESSION).unwrap();
    install_built_program(&machine.fixture, KEEPER_PROGRAM).unwrap();

    let told = machine
        .switched((SESSION, "clear"), (CLEARED_SESSION, "clear"))
        .unwrap();
    let kept_after_the_clear = machine.record_of_the_session(CLEARED_SESSION).unwrap();
    machine
        .told_as_ben_joins_on(CLEARED_SESSION, &mut server)
        .unwrap();
    let joined = machine.record_of_the_session(CLEARED_SESSION).unwrap();

    assert!(
        kept.contains("\nnetwork-local\n"),
        "ben joined elsewhere than in {LOCAL_NETWORK}"
    );
    assert_eq!(told, one_line(&[BEN_OF_LOCAL_IS_LED_BY_AN_INVITATION]));
    assert_eq!(kept_after_the_clear, kept);
    assert!(
        joined.contains("\ninvitation-") && !joined.contains("\nnetwork-"),
        "ben joined by the invitation, and his record is {joined}"
    );
}

/// Decision 4a, with the real programs, a handed key and an invitation to `lab`: once no keeper can be run any more, ben of `lab` is himself again though `ESTAFETTE_NETWORK` names `local`, and ben of `local` does not become ben of `lab`.
#[test]
fn the_server_says_as_whom_4a_without_a_keeper_ben_is_himself_by_his_own_invitation_and_nobody_by_another()
 {
    let ben_of_local_is_led = one_line(&[BEN_OF_LOCAL_IS_LED_BY_AN_INVITATION]);
    for (joined_in, told, answered) in [
        (NETWORK, "", ("you", BENS_NAME)),
        (
            LOCAL_NETWORK,
            &*ben_of_local_is_led,
            ("code", NOT_JOINED_CODE),
        ),
    ] {
        let mut machine = PluginMachine::with_the_built_program().unwrap();
        let cards_of_the_owner = machine.fixture.root.join("cards-of-the-owner");
        let invitation = invitation_with_a_card_in(&cards_of_the_owner).unwrap();
        let invitation = invitation.trim_end();
        machine
            .fixture
            .type_to_the_keeper(&["network", "join", invitation])
            .unwrap();
        let key = machine.made_key().unwrap();
        machine.hands_the_key(Some(&key));
        machine.persons_variables.push(if joined_in == NETWORK {
            (INVITATION_VARIABLE, invitation.into())
        } else {
            (Variable::Network.name(), joined_in.into())
        });
        machine.joins(SESSION, &json!({"name": BENS_NAME})).unwrap();
        let kept = machine.record_of_the_session(SESSION).unwrap();
        machine.hands_the_key(Some(&key));
        machine.persons_variables.extend([
            (Variable::Network.name(), LOCAL_NETWORK.into()),
            (INVITATION_VARIABLE, invitation.into()),
        ]);
        machine.has_no(KEEPER_PROGRAM).unwrap();

        let (told_at_the_resume, who_is_here) = machine
            .told_at_a_resume_and_answered_who_is_here(SESSION)
            .unwrap();

        assert!(
            kept.contains(&format!("\nnetwork-{joined_in}\n")),
            "ben joined elsewhere than in {joined_in}"
        );
        assert_eq!(told_at_the_resume, told, "{joined_in}");
        let (field, value) = answered;
        assert_eq!(who_is_here[field], value, "{joined_in}: {who_is_here}");
        assert_eq!(
            machine.record_of_the_session(SESSION).unwrap(),
            kept,
            "{joined_in}"
        );
    }
}

/// Point 13: a `join` cut by Escape is the session's own however the session came beside its server, and its name goes on like any other.
#[test]
fn the_server_says_as_whom_13_a_cut_join_is_kept_however_the_session_came_beside_the_server() {
    type Entering = fn(&PluginMachine) -> io::Result<String>;
    let ways: [(&str, Entering); 6] = [
        ("resumed beside a server that nobody joined on", |machine| {
            machine.arguments_of_the_server_of(OTHER_SESSION)?;
            machine.told_as_the_person_switches(OTHER_SESSION, (SESSION, "resume"))
        }),
        ("cleared", |machine| {
            machine.arguments_of_the_server_of(OTHER_SESSION)?;
            machine.switched((OTHER_SESSION, "clear"), (SESSION, "clear"))
        }),
        ("cleared under a name", |machine| {
            machine.joined_as(OTHER_SESSION, OWN_NAME)?;
            machine.switched((OTHER_SESSION, "clear"), (SESSION, "clear"))
        }),
        ("back beside its own server", |machine| {
            machine.joined_as(SESSION, OWN_NAME)?;
            machine.told_as_the_person_switches(SESSION, (OTHER_SESSION, "resume"))?;
            machine.told_as_the_person_switches(OTHER_SESSION, (SESSION, "resume"))
        }),
        (
            "taken up beside a server started before its id was known",
            |machine| {
                machine.keeps_as_the_name_of(SESSION, &format!("{OWN_NAME}\nkey-of-another\n"))?;
                machine.arguments_of_the_server_of(OTHER_SESSION)?;
                machine.told_at_the_start_of(SESSION, "resume")
            },
        ),
        (
            "entered under the server's name after a session that no hook noted as left",
            |machine| {
                machine.joined_as(OTHER_SESSION, OWN_NAME)?;
                machine.keeps_as_the_name_of(SESSION, &format!("{OWN_NAME}\n"))?;
                machine.told_at_the_start_of(SESSION, "resume")
            },
        ),
    ];
    for (way, enters) in ways {
        let machine = PluginMachine::new().unwrap();
        enters(&machine).unwrap();
        machine
            .its_server_says(&said_by_a_member_of(NETWORK_OF_THE_SESSION, BENS_NAME))
            .unwrap();

        let at_a_compaction = machine.told_at_the_start_of(SESSION, "compact").unwrap();
        let at_a_clear = machine
            .switched((SESSION, "clear"), (CLEARED_SESSION, "clear"))
            .unwrap();

        assert_eq!(
            at_a_compaction,
            one_line(&TOLD_AT_A_COMPACTION_BESIDE_ITS_OWN_SERVER),
            "{way}"
        );
        assert_eq!(at_a_clear, one_line(&SHOWN_AND_ANSWERED), "{way}");
        assert_eq!(
            machine.arguments_of_the_server_of(CLEARED_SESSION).unwrap(),
            "mcp --name ben\n",
            "{way}"
        );
    }
}

/// Decision 4a: an answered `join` that the server's word does not follow is kept with the network the person names, else with the one kept for this very name, else with none, and is completed at the next moment.
#[test]
fn the_server_says_as_whom_4a_an_answered_join_beside_a_mute_server_is_kept_by_what_is_known_and_completed_later()
 {
    let names_work = Some((Variable::Network.name(), "work"));
    for (kept, word, name, kept_at_the_join) in [
        (
            "anna\nnetwork-team\n",
            None,
            OWN_NAME,
            "anna\nnetwork-team\n",
        ),
        ("anna\nnetwork-team\n", None, ANOTHERS_NAME, "ben\n"),
        (
            "anna\nnetwork-team\n",
            names_work,
            OWN_NAME,
            "anna\nnetwork-work\n",
        ),
        (
            "anna\nnetwork-team\n",
            Some((INVITATION_VARIABLE, AN_INVITATION)),
            OWN_NAME,
            &format!("anna\ninvitation-{DIGEST_OF_AN_INVITATION}\n"),
        ),
        ("", None, OWN_NAME, "anna\n"),
    ] {
        let mut machine = PluginMachine::new().unwrap();
        machine.keeps_as_the_name_of(SESSION, kept).unwrap();
        machine.persons_variables = word
            .iter()
            .map(|(variable, value)| (*variable, value.into()))
            .collect();
        machine.arguments_of_the_server_of(SESSION).unwrap();
        machine.its_server_says("").unwrap();
        let record = machine.plugin_data().join("names").join(SESSION);

        machine.joined_as(SESSION, name).unwrap();
        let at_the_join = fs::read_to_string(&record).unwrap();
        machine
            .its_server_says(&said_by_a_member_of("work", name))
            .unwrap();
        machine.told_at_the_start_of(SESSION, "compact").unwrap();

        assert_eq!(at_the_join, kept_at_the_join, "{kept:?} {word:?} {name}");
        assert!(
            fs::read_to_string(&record)
                .unwrap()
                .starts_with(&format!("{name}\nnetwork-work\n")),
            "{kept:?} {word:?} {name}"
        );
    }
}

/// A `join` which another session had cut short lands after a session entered beside its server was cleared, and leaves that one's name as it was.
#[test]
fn one_plugin_a_harness_18_a_cleared_session_beside_anothers_server_keeps_its_own_name() {
    let machine = PluginMachine::new().unwrap();
    machine
        .joined_in(NETWORK_OF_THE_SESSION, SESSION, OWN_NAME)
        .unwrap();
    machine.arguments_of_the_server_of(OTHER_SESSION).unwrap();
    machine
        .told_as_the_person_switches(OTHER_SESSION, (SESSION, "resume"))
        .unwrap();
    machine
        .switched((SESSION, "clear"), (CLEARED_SESSION, "clear"))
        .unwrap();

    machine
        .its_server_says(&said_by_a_member_of(NETWORK_OF_THE_SESSION, ANOTHERS_NAME))
        .unwrap();

    assert_eq!(
        machine
            .told_at_the_start_of(CLEARED_SESSION, "compact")
            .unwrap(),
        told_of_a_server_that_speaks_as(ANOTHERS_NAME)
    );
    assert_eq!(
        machine.arguments_of_the_server_of(CLEARED_SESSION).unwrap(),
        "mcp --name anna\n"
    );
}

/// Decision 3 of "A member shows a card": the card that ben linked in one network is neither given to nor asked for of a ben of another, and one kept by an older plugin goes on with the first network its member is known in.
#[test]
fn a_member_shows_a_card_3_a_card_linked_in_one_network_is_not_shown_by_the_same_name_in_another() {
    let mut machine = PluginMachine::with_a_program_that_takes_a_card().unwrap();
    let annas = machine.standing_card(ANNAS_CARD_PATH).unwrap();
    machine
        .joined_with_card(FOURTH_SESSION, "anna", &annas)
        .unwrap();
    machine.joined_in("team", SESSION, "anna").unwrap();
    machine.persons_variables = vec![(Variable::Network.name(), "local".into())];
    machine.arguments_of_the_server_of(OTHER_SESSION).unwrap();
    machine
        .its_server_says(&said_by_a_member_of("local", "anna"))
        .unwrap();

    let told_in_local = machine.joined_as(OTHER_SESSION, "anna").unwrap();
    let given_in_local = machine.words_of_the_server_of(OTHER_SESSION).unwrap();
    machine.persons_variables = Vec::new();
    let given_in_team = machine.words_of_the_server_of(SESSION).unwrap();

    assert_eq!(told_in_local, beside_an_answered_join(&SHOWN_AND_ANSWERED));
    assert_eq!(given_in_local, server_words("anna", None));
    assert_eq!(given_in_team, server_words("anna", Some(&annas)));
}
