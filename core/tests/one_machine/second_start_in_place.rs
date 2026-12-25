use std::ffi::OsString;
use std::io::{self, ErrorKind, Write};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

use estafette_trace_reader::TraceLine;
use serde_json::json;

use crate::local_network::{AMY_CARD, AMY_HANDLE, LocalNetwork, NETWORK};
use crate::member::Member;
use crate::scratch_machine::KeptFilesPolicy;
use crate::scratch_machine::bounded_command::{self, COMMAND_ENDS_WITHIN, wait_with_output_within};
use crate::scratch_machine::owned_process::OwnedProcess;
use crate::way_out_through_a_web_proxy::{
    ALL_PROXY, HTTPS_PROXY, NO_PROXY, NO_PROXY_IN_LOWER_CASE, NetworkBehindAWebProxy, THIS_MACHINE,
    assert_finds_its_home_relay, passed_over_line, socks_proxy_address,
};
use crate::web_proxy::PROXY_PASSWORD;

#[path = "../common/process_listing.rs"]
mod process_listing;

use process_listing::arguments_and_environment_of;

/// The variable the first start hands the names of the variables passed over on in.
const HANDED_ON: &str = "ESTAFETTE_PROXIES_PASSED_OVER";
/// The variable that names the web proxy for HTTPS, in lower case.
const HTTPS_PROXY_IN_LOWER_CASE: &str = "https_proxy";
/// The event a member records for each variable it passed over, and its field naming the variable.
const PASSED_OVER_EVENT: &str = "process.proxy_passed_over";
const VARIABLE_FIELD: &str = "variable";
/// The event a process records when it starts.
const STARTED_EVENT: &str = "process.started";
/// The name a test starts the program under, which is not its file's.
const ANOTHER_NAME: &str = "estafette-under-another-name";
/// The exit code of a command that failed (spec 3.13).
const FAILURE_EXIT_CODE: i32 = 1;
/// The first line an MCP client sends.
const FIRST_LINE: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"first-line","version":"0"}}}"#;
/// The request id the first line carries and its answer repeats.
const FIRST_REQUEST_ID: u64 = 1;

/// The address of a web proxy that nothing answers at: port 9 of this machine, which no test listens on.
const DEAD_WEB_PROXY: &str = "http://127.0.0.1:9";
/// A list of exempt hosts that does not name the relay.
const ANOTHER_HOST: &str = "other.example";

/// A member on a network whose relay it reaches with no proxy, in an environment that holds the variables, once it claimed its card.
#[track_caller]
fn member_reaching_its_relay_directly(
    test_tag: &str,
    variables: &[(&'static str, OsString)],
) -> (NetworkBehindAWebProxy, Member) {
    let network = NetworkBehindAWebProxy::start_reached_directly(test_tag);
    for (variable, value) in variables {
        network.network.set_variable(variable, value.clone());
    }
    let amy = network.member_claiming(&network.network.create_card(AMY_CARD, AMY_HANDLE));
    (network, amy)
}

/// A server started by the command, under another name, whose standard input held an MCP client's first line before the start, once it answered that line, with the pipe that keeps its input open.
#[track_caller]
fn server_that_answered_a_line_sent_before_its_start(
    network: &LocalNetwork,
    mut command: Command,
) -> (OwnedProcess, io::PipeWriter) {
    let (input, mut client) = io::pipe().unwrap();
    writeln!(client, "{FIRST_LINE}").unwrap();
    let (process, answers) = network.machine().start_printing_lines(
        command
            .arg0(ANOTHER_NAME)
            .args(["mcp", NETWORK])
            .stdin(input)
            .stderr(Stdio::null()),
        ANOTHER_NAME,
        COMMAND_ENDS_WITHIN,
    );
    let (_arrived, answer) = answers.recv().unwrap();
    let answer: serde_json::Value = serde_json::from_str(&answer).unwrap();
    assert_eq!(answer["id"], json!(FIRST_REQUEST_ID), "{answer}");
    (process, client)
}

/// The words of the listing that name one of the variables, in order of their text.
fn variables_among(words: &[String], names: &[&str]) -> Vec<String> {
    let mut found: Vec<String> = words
        .iter()
        .filter(|word| {
            word.split_once('=')
                .is_some_and(|(name, _value)| names.contains(&name))
        })
        .cloned()
        .collect();
    found.sort();
    found
}

/// Requires the member's one trace to name one start of the process and those variables passed over, each once.
#[track_caller]
fn assert_trace_names_passed_over(member: &Member, wanted: &[&str]) {
    let lines: Vec<TraceLine> = member.wait_until("the claim", COMMAND_ENDS_WITHIN, Some);
    let started = lines.iter().filter(|line| line.event == STARTED_EVENT);
    assert_eq!(started.count(), 1);
    let passed_over: Vec<_> = lines
        .iter()
        .filter(|line| line.event == PASSED_OVER_EVENT)
        .map(|line| line.value(VARIABLE_FIELD).unwrap().clone())
        .collect();
    assert_eq!(passed_over, wanted);
}

#[test]
fn session_from_what_it_is_handed_decision_16_a_member_whose_environment_names_a_socks_proxy_for_every_scheme_finds_its_home_relay()
 {
    let (network, amy) =
        member_reaching_its_relay_directly("ss1", &[(ALL_PROXY, socks_proxy_address())]);

    assert_finds_its_home_relay(&amy);

    assert_trace_names_passed_over(&amy, &[ALL_PROXY]);
    network.assert_no_file_holds_the_password();
}

#[test]
fn session_from_what_it_is_handed_decision_16_a_member_whose_environment_names_a_socks_proxy_for_https_finds_its_home_relay()
 {
    let (_network, amy) =
        member_reaching_its_relay_directly("ss2", &[(HTTPS_PROXY, socks_proxy_address())]);

    assert_finds_its_home_relay(&amy);
}

#[test]
fn session_from_what_it_is_handed_decision_16_a_member_whose_relay_the_second_exempt_list_alone_names_finds_its_home_relay()
 {
    let (_network, amy) = member_reaching_its_relay_directly(
        "ss3",
        &[
            (HTTPS_PROXY, DEAD_WEB_PROXY.into()),
            (NO_PROXY, ANOTHER_HOST.into()),
            (NO_PROXY_IN_LOWER_CASE, THIS_MACHINE.into()),
        ],
    );

    assert_finds_its_home_relay(&amy);
}

#[test]
fn session_from_what_it_is_handed_decision_16_a_second_start_keeps_the_process_its_name_its_arguments_and_its_pipes_and_is_handed_names_and_never_a_value()
 {
    let network = LocalNetwork::create("ss4", &KeptFilesPolicy::from_environment());
    let usable = format!("http://session:{PROXY_PASSWORD}@127.0.0.1:9");
    network.set_variable(HTTPS_PROXY, socks_proxy_address());
    network.set_variable(HTTPS_PROXY_IN_LOWER_CASE, socks_proxy_address());
    network.set_variable(ALL_PROXY, usable.clone().into());
    network.set_variable(NO_PROXY, "one.example, two.example".into());
    network.set_variable(NO_PROXY_IN_LOWER_CASE, "two.example three.example".into());

    let (process, _client) =
        server_that_answered_a_line_sent_before_its_start(&network, network.machine().command());

    let process_id = process.child().id();
    let words = arguments_and_environment_of(process_id);
    assert_eq!(words[..3], [ANOTHER_NAME, "mcp", NETWORK]);
    assert!(words[3].contains('='), "a further argument: {}", words[3]);
    let joined = "one.example,three.example,two.example";
    assert_eq!(
        variables_among(
            &words,
            &[
                HTTPS_PROXY,
                HTTPS_PROXY_IN_LOWER_CASE,
                ALL_PROXY,
                NO_PROXY,
                NO_PROXY_IN_LOWER_CASE,
                HANDED_ON
            ]
        ),
        [
            format!("{ALL_PROXY}={usable}"),
            format!("{HANDED_ON}={process_id}:{HTTPS_PROXY},{HTTPS_PROXY_IN_LOWER_CASE}"),
            format!("{NO_PROXY}={joined}"),
            format!("{NO_PROXY_IN_LOWER_CASE}={joined}"),
        ]
    );
}

#[test]
fn session_from_what_it_is_handed_decision_16_names_handed_on_from_outside_neither_keep_a_member_from_its_home_relay_nor_are_said()
 {
    let (_network, amy) = member_reaching_its_relay_directly(
        "ss5",
        &[
            (HANDED_ON, "1:HTTPS_PROXY,all_proxy".into()),
            (ALL_PROXY, socks_proxy_address()),
        ],
    );

    assert_finds_its_home_relay(&amy);

    assert_trace_names_passed_over(&amy, &[ALL_PROXY]);
}

#[test]
fn session_from_what_it_is_handed_decision_16_names_handed_on_from_outside_are_not_said_where_no_variable_is_passed_over()
 {
    let (_network, amy) =
        member_reaching_its_relay_directly("ss6", &[(HANDED_ON, "HTTPS_PROXY".into())]);

    assert_trace_names_passed_over(&amy, &[]);
}

/// A list of exempt hosts so long that the system takes an environment that holds two of them, and refuses one that holds each of them twice.
fn long_exempt_list(domain: &str) -> String {
    const HOSTS: u32 = if cfg!(target_os = "macos") { 2700 } else { 900 };
    let hosts: Vec<String> = (0..HOSTS)
        .map(|host| format!("{host:0100}.{domain}"))
        .collect();
    hosts.join(",")
}

/// A network with one card whose environment calls for a second start, once the system refused a start of the program with both exempt lists joined in each variable.
pub fn network_that_cannot_start_the_program_again(test_tag: &str) -> LocalNetwork {
    let network = LocalNetwork::create(test_tag, &KeptFilesPolicy::from_environment());
    network.create_card(AMY_CARD, AMY_HANDLE);
    network.set_variable(ALL_PROXY, socks_proxy_address());
    let lists = ["one.example", "two.example"].map(long_exempt_list);
    let joined = lists.join(",");
    let refused = network
        .machine()
        .command()
        .env(NO_PROXY, &joined)
        .env(NO_PROXY_IN_LOWER_CASE, &joined)
        .spawn()
        .unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::ArgumentListTooLong);
    let [first_list, second_list] = lists;
    network.set_variable(NO_PROXY, first_list.into());
    network.set_variable(NO_PROXY_IN_LOWER_CASE, second_list.into());
    network
}

#[test]
fn session_from_what_it_is_handed_decision_16_a_server_that_cannot_be_started_again_goes_on_and_answers_the_line_sent_before_its_start()
 {
    let network = network_that_cannot_start_the_program_again("ss7");

    let (_process, _client) =
        server_that_answered_a_line_sent_before_its_start(&network, network.machine().command());
}

/// The command's program and environment, started through the system's loader by name, as one who brings a newer glibc starts it.
#[cfg(target_os = "linux")]
fn through_the_loader(command: &Command) -> Command {
    const LOADER: &str = if cfg!(target_arch = "x86_64") {
        "/lib64/ld-linux-x86-64.so.2"
    } else {
        "/lib/ld-linux-aarch64.so.1"
    };
    let mut loader = Command::new(LOADER);
    loader.arg(command.get_program()).env_clear().envs(
        command
            .get_envs()
            .filter_map(|(name, value)| Some((name, value?))),
    );
    loader
}

#[cfg(target_os = "linux")]
#[test]
fn session_from_what_it_is_handed_decision_16_a_server_started_through_the_loader_by_name_goes_on_and_answers_the_line_sent_before_its_start()
 {
    let network = LocalNetwork::create("ss10", &KeptFilesPolicy::from_environment());
    network.set_variable(ALL_PROXY, socks_proxy_address());

    let (_process, _client) = server_that_answered_a_line_sent_before_its_start(
        &network,
        through_the_loader(&network.machine().command()),
    );
}

#[test]
fn session_from_what_it_is_handed_decision_16_a_doctor_that_cannot_be_started_again_says_once_what_it_passed_over_and_fails_on_a_closed_output_as_ever()
 {
    let network = network_that_cannot_start_the_program_again("ss8");
    let (reader, closed_output) = io::pipe().unwrap();
    drop(reader);

    let doctor = network
        .machine()
        .command()
        .args(["doctor", NETWORK])
        .stdin(Stdio::null())
        .stdout(closed_output)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let diagnosed = wait_with_output_within(doctor, COMMAND_ENDS_WITHIN).unwrap();

    let said = String::from_utf8(diagnosed.stderr).unwrap();
    let passed_over: Vec<&str> = said
        .lines()
        .filter(|line| line.contains("passed over"))
        .collect();
    assert_eq!(passed_over, [passed_over_line(ALL_PROXY)]);
    assert_eq!(diagnosed.status.code(), Some(FAILURE_EXIT_CODE), "{said}");
}

#[test]
fn session_from_what_it_is_handed_decision_16_a_server_whose_proxy_is_usable_and_whose_exempt_lists_agree_starts_once()
 {
    let network = LocalNetwork::create("ss9", &KeptFilesPolicy::from_environment());
    network.set_variable(HTTPS_PROXY, DEAD_WEB_PROXY.into());
    network.set_variable(NO_PROXY, "one.example,TWO.example".into());
    network.set_variable(NO_PROXY_IN_LOWER_CASE, "two.example,one.example".into());

    let (process, _client) =
        server_that_answered_a_line_sent_before_its_start(&network, network.machine().command());

    let words = arguments_and_environment_of(process.child().id());
    assert_eq!(
        variables_among(&words, &[HANDED_ON, NO_PROXY, NO_PROXY_IN_LOWER_CASE]),
        [
            "NO_PROXY=one.example,TWO.example",
            "no_proxy=two.example,one.example"
        ]
    );
}
