//! What the commands that a person types ask their keeper for, and what they read themselves: nothing.

use std::collections::BTreeSet;
use std::process::{Child, Stdio};

use estafette::config::{Host as KeptHost, HostOrigin};

use super::keeping_the_hosts::{FIRST_RELAY, SECOND_RELAY};
use super::refused_or_failed::{NO_ANSWER_IN_TIME, never_answering};
use super::*;
use crate::bounded_command::wait_with_output_within;
use crate::no_key_handed::{NO_KEY_HANDED, NO_KEY_HANDED_IN};

const DOCTOR: &str = "doctor";
const SHOW_PEERS: &str = "show-peers";
const TEST_SEND: &str = "test-send";
const TAIL: &str = "tail";
const USAGE_ERROR_CODE: i32 = 2;
const A_CHECK_FAILED: i32 = 3;
/// A sentence that no program of estafette writes.
const SENTENCE: &str = "The key of the operator lies in the other safe.";

/// The command beside the stand-in keeper, without a trace.
fn beside_the_keeper<'word>(command: &'word str, words: &[&'word str]) -> Vec<&'word str> {
    [&[command, KEEPER_OPTION, STAND_IN, NO_DEBUG], words].concat()
}

/// What the ended command wrote to standard output and to standard error.
fn told_by(ended: &Output) -> (String, String) {
    let text = |stream: &[u8]| String::from_utf8(stream.to_vec()).unwrap();
    (text(&ended.stdout), text(&ended.stderr))
}

impl Home {
    /// The output of the command beside the stand-in keeper, run to its end.
    fn asking(&self, command: &str, words: &[&str]) -> Output {
        self.estafette(&beside_the_keeper(command, words))
    }

    /// `tail` beside the stand-in keeper, with or without a trace by the option.
    fn tail(&self, tracing: &str) -> RunningTail {
        self.running_tail(self.command(
            Path::new(ESTAFETTE),
            &[TAIL, KEEPER_OPTION, STAND_IN, tracing],
        ))
    }

    /// `tail` beside the stand-in keeper as `nohup` starts it, with the hangup signal ignored.
    fn tail_without_hangup(&self) -> RunningTail {
        const IGNORES_HANGUP: &str = "trap '' HUP\nexec \"$0\" \"$@\"";
        self.running_tail(self.command(
            Path::new("/bin/sh"),
            &[
                "-c",
                IGNORES_HANGUP,
                ESTAFETTE,
                TAIL,
                KEEPER_OPTION,
                STAND_IN,
                NO_DEBUG,
            ],
        ))
    }

    /// Makes the network `local` among the files of this home itself, where the stand-in looks for nothing.
    fn make_a_network_beside_the_stand_in(&self) {
        let made = self
            .command(&real_keeper(), &["network", "create", LOCAL_NETWORK])
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }

    /// The `tail` that the command starts.
    fn running_tail(&self, mut command: Command) -> RunningTail {
        let printed = self.root.join("tail.stdout");
        let running = command
            .stdin(Stdio::null())
            .stdout(fs::File::create(&printed).unwrap())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        RunningTail {
            running: Some(running),
            printed,
        }
    }
}

/// A `tail` that runs until it is interrupted, killed and reaped when dropped before.
struct RunningTail {
    running: Option<Child>,
    printed: PathBuf,
}

impl Drop for RunningTail {
    fn drop(&mut self) {
        if let Some(running) = &mut self.running {
            drop(running.kill());
            drop(running.wait());
        }
    }
}

impl RunningTail {
    /// Interrupts the command as a person does, requires it to end well, and gives what it told on standard error.
    fn told_at_its_end(mut self) -> String {
        let running = self.running.take().unwrap();
        send_signal(running.id(), Signal::SIGINT);
        let ended = wait_with_output_within(running, COMMAND_ENDS_WITHIN).unwrap();
        assert!(ended.status.success(), "{ended:?}");
        told_by(&ended).1
    }
}

#[test]
fn meet_a_session_though_none_of_the_files_of_their_own_home_may_be_read() {
    let home = Home::empty("beside-closed")
        .with_closed(NETWORKS_FROM_HOME)
        .with_closed(CARDS_FROM_HOME);
    let mut anna = home.session_past_the_stand_in("anna");
    anna.take_a_new_card_as("anna");

    let shown = told_by(&home.asking(SHOW_PEERS, &[]));
    let checked = told_by(&home.asking(DOCTOR, &[]));
    let sent = told_by(&home.asking(TEST_SEND, &["anna", "hello"]));
    let tail = home.tail(NO_DEBUG);
    found_in_time("presence of anna", || {
        fs::read_to_string(&tail.printed)
            .unwrap()
            .lines()
            .any(|line| line.starts_with("presence\t") && line.contains("\tanna\t"))
            .then_some(())
    });
    assert_eq!(told_beside_the_usual_line(&tail.told_at_its_end()), "");

    assert!(shown.0.starts_with("anna\tonline\t"), "{shown:?}");
    assert_eq!(told_beside_the_usual_line(&shown.1), "");
    let checks: Vec<&str> = checked.0.lines().collect();
    assert_eq!(checks.len(), 3, "{checked:?}");
    assert_eq!(
        checks[0],
        "network\tpass\thanded over by the keeper; hosts named: 0"
    );
    assert!(checks[1].starts_with("relays\tpass\t"), "{checked:?}");
    assert_eq!(checks[2], "peers\tpass\tpeers seen by the observer: 1");
    assert_eq!(told_beside_the_usual_line(&checked.1), "");
    assert!(sent.0.starts_with("delivered\t"), "{sent:?}");
    assert_eq!(told_beside_the_usual_line(&sent.1), "");
    anna.wait_until_received("hello");
}

#[test]
fn ask_for_the_network_once_and_test_send_for_its_member_which_it_makes_only_where_none_is_kept() {
    let home = Home::empty("beside-asked");
    let besides_the_members = || {
        let asked = home.asked();
        fs::write(home.of_the_keeper().join("asked"), "").unwrap();
        assert!(asked.contains(&"members".to_owned()), "{asked:?}");
        asked
            .into_iter()
            .filter(|asked| asked != "members")
            .collect::<Vec<String>>()
    };

    for command in [SHOW_PEERS, DOCTOR] {
        home.asking(command, &[]);
        assert_eq!(besides_the_members(), ["network"], "{command}");
    }
    let nobody = home.asking(TEST_SEND, &["ben", "hello"]);
    assert_eq!(
        besides_the_members(),
        ["network", "key operator", "new-key operator"]
    );
    home.asking(TEST_SEND, &["ben", "hello"]);
    assert_eq!(besides_the_members(), ["network", "key operator"]);

    assert_eq!(nobody.status.code(), Some(1));
    let (output, told) = told_by(&nobody);
    assert_eq!(
        (
            output,
            lines_holding(&told, "the message was not delivered")
        ),
        (
            String::new(),
            format!(
                "the message was not delivered: No present member has that name, so nothing was sent. `estafette show-peers --keeper '{STAND_IN}'` lists who is in the network now.\n"
            )
        )
    );
}

#[test]
fn ask_for_the_members_again_at_each_look_for_them_and_for_nothing_else_again() {
    const LOOKS: usize = 3;
    let home = Home::empty("beside-often");

    let tail = home.tail(NO_DEBUG);
    found_in_time("third look for the members", || {
        (home.times_asked("members") >= LOOKS).then_some(())
    });
    assert_eq!(told_beside_the_usual_line(&tail.told_at_its_end()), "");

    assert_eq!(home.times_asked("network"), 1);
    assert_eq!(home.asked().len(), home.times_asked("members") + 1);
}

#[test]
fn hold_the_member_that_test_send_is_for_as_long_as_it_runs() {
    let home = Home::empty("beside-held");
    let sending = home
        .command(
            Path::new(ESTAFETTE),
            &beside_the_keeper(TEST_SEND, &["ben", "hello"]),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    found_in_time("test-send that holds its member", || {
        (home.end_of_a_look_at("operator") == Some(HELD_BY_A_LIVING_SESSION)).then_some(())
    });

    let second = home.asking(TEST_SEND, &["ben", "hello"]);
    let first = wait_with_output_within(sending, COMMAND_ENDS_WITHIN).unwrap();

    assert_eq!(second.status.code(), Some(1));
    let (output, told) = told_by(&second);
    assert_eq!(
        (output, lines_holding(&told, NAME_IN_USE)),
        (String::new(), format!("{NAME_IN_USE}\n"))
    );
    assert_eq!(first.status.code(), Some(1), "{first:?}");
    home.assert_soon_free("operator");
}

/// A home with a stand-in keeper, whose environment invites to a network that names a host.
fn home_invited(tag: &str) -> Home {
    let (network, _owner) = network_without_a_host();
    Home::empty(tag).with_variable(INVITATION_VARIABLE, &line_of_an_invitation_to(&network))
}

/// Requires that the keeper was asked for the things alone, and that no network was made or joined.
fn assert_asked_alone_for(asked: &[&str], home: &Home) {
    assert_eq!(home.asked(), asked);
    home.assert_no_network_was_made();
}

#[test]
fn tail_lives_on_past_the_end_of_its_terminal_where_it_is_started_so() {
    let home = Home::empty("hangup");
    let tail = home.tail_without_hangup();
    found_in_time("question for the network", || {
        (home.times_asked("network") == 1).then_some(())
    });

    send_signal(tail.running.as_ref().unwrap().id(), Signal::SIGHUP);

    tail.told_at_its_end();
}

#[test]
fn doctor_goes_by_the_invitation_alone_where_its_keeper_does_not_have_that_network() {
    let home = home_invited("invited-doctor");

    assert_doctor_goes_by_the_invitation_alone(&home);

    assert_asked_alone_for(&["network"], &home);
}

/// Requires the doctor to tell of the invitation alone and to say nothing of its keeper.
#[track_caller]
fn assert_doctor_goes_by_the_invitation_alone(home: &Home) {
    let (checked, told) = told_by(&home.asking(DOCTOR, &[]));
    assert!(
        checked.starts_with(
            "network\tpass\thanded over by the invitation in ESTAFETTE_INVITATION; hosts named: 1\nrelays\tfail\t"
        ),
        "{checked}"
    );
    assert!(!checked.contains("keeper"), "{checked}");
    assert_eq!(told_beside_the_usual_line(&told), "");
}

/// The refusal of more words than a message to a member takes beside a keeper.
const WORDS_BESIDE_THE_KEEPER: &str = "error: beside a keeper the network is the one that the invitation in ESTAFETTE_INVITATION names, else the keeper's, so its name is left out of the call, and a message of several words stands in quotes";
/// What a keeper does that prints the network written beside it.
const PRINTS_THE_NETWORK: &str = "cat \"$STAND_IN/network.text\"";

#[test]
fn doctor_goes_by_the_invitation_alone_where_its_keeper_refuses_or_fails_or_has_another_network() {
    let (invited, _owner) = network_without_a_host();
    let (another, _owner) = network_without_a_host();
    let of_another_secret = NetworkConfig {
        secret: another.secret.clone(),
        ..invited.clone()
    };
    let of_another_owner = NetworkConfig {
        owner: another.owner.clone(),
        ..invited.clone()
    };
    for (kept, doing) in [
        (&another, format!("echo '{SENTENCE}' >&2\nexit 3")),
        (&another, "exit 7".to_owned()),
        (&another, "echo no network".to_owned()),
        (&another, "exec tail -f /dev/null".to_owned()),
        (&another, PRINTS_THE_NETWORK.to_owned()),
        (&of_another_secret, PRINTS_THE_NETWORK.to_owned()),
        (&of_another_owner, PRINTS_THE_NETWORK.to_owned()),
    ] {
        let home = Home::empty("invited-refused")
            .with_variable(INVITATION_VARIABLE, &line_of_an_invitation_to(&invited))
            .with_network(kept);
        home.have_the_keeper_do("network", &doing);

        assert_doctor_goes_by_the_invitation_alone(&home);

        assert_eq!(home.asked(), ["network"], "{doing}");
    }
}

/// The relays that the doctor's line of them names, each of a host that nobody runs.
fn relays_tried(checked: &str) -> BTreeSet<&str> {
    checked
        .lines()
        .find(|line| line.starts_with("relays\t"))
        .unwrap()
        .split_whitespace()
        .filter(|word| word.ends_with(".invalid/"))
        .collect()
}

/// A home whose keeper has the network with the first host at its first relay, invited to that network by a host at another relay.
pub fn home_beside_a_kept_host(
    tag: &str,
    invited: impl FnOnce(WirePublicKey) -> WirePublicKey,
) -> Home {
    let home = Home::empty(tag);
    home.type_to_the_keeper(&["network", "create", INVITED_NETWORK]);
    let mut kept = home.kept_network_named(INVITED_NETWORK);
    let host = WirePublicKey::from(SecretKey::generate().public());
    kept.hosts.push(KeptHost {
        id: host,
        relay: FIRST_RELAY.to_owned(),
        ts: Some(1),
        origin: HostOrigin::Configured,
    });
    let file = home.kept_file(&format!("{INVITED_NETWORK}.toml"));
    fs::write(&file, kept.validated_text(&file).unwrap()).unwrap();
    let line = line_of_an_invitation_naming(&invited(host), SECOND_RELAY, &kept);
    home.with_variable(INVITATION_VARIABLE, &line)
}

/// What the doctor checks in the home, which it says on standard output alone.
fn checked_quietly(home: &Home) -> String {
    let (checked, told) = told_by(&home.asking(DOCTOR, &[]));
    assert_eq!(told_beside_the_usual_line(&told), "");
    assert_eq!(home.times_asked("network"), 1);
    checked
}

/// What a person is told of the host that the keeper has at its first relay and the invitation names at the second.
pub fn told_of_the_host_that_stays() -> String {
    format!(
        "the invitation in ESTAFETTE_INVITATION names a host of network {INVITED_NETWORK} at another domain than the keeper, and the keeper's is used, since nothing tells which is newer: {FIRST_RELAY} stays, not {SECOND_RELAY}. If the host has moved, `estafette-keeper network add-host {INVITED_NETWORK} '<host address line>'` changes it there"
    )
}

#[test]
fn doctor_tells_which_hosts_the_keeper_and_which_the_invitation_names_and_tries_them_all() {
    let checked = checked_quietly(&home_beside_a_kept_host("invited-both", |_kept| {
        WirePublicKey::from(SecretKey::generate().public())
    }));

    assert_eq!(
        checked.lines().next().unwrap(),
        format!(
            "network\tpass\thanded over by the invitation in ESTAFETTE_INVITATION and by the keeper; hosts named: 2; by the keeper: {FIRST_RELAY}; by the invitation alone: {SECOND_RELAY}"
        )
    );
    assert_eq!(relays_tried(&checked), [FIRST_RELAY, SECOND_RELAY].into());
}

#[test]
fn doctor_tells_of_a_host_that_both_name_at_two_domains_and_tries_the_keepers() {
    let checked = checked_quietly(&home_beside_a_kept_host("invited-moved", |kept| kept));

    assert_eq!(
        checked.lines().next().unwrap(),
        format!(
            "network\tpass\thanded over by the invitation in ESTAFETTE_INVITATION and by the keeper; hosts named: 1; by the keeper: {FIRST_RELAY}; by the invitation alone: none; {}",
            told_of_the_host_that_stays()
        )
    );
    assert_eq!(relays_tried(&checked), [FIRST_RELAY].into());
}

/// Requires the text on standard error to tell once of the host that stays.
#[track_caller]
fn assert_told_once_of_the_host_that_stays(told: &str) {
    assert_eq!(
        lines_holding(told, "at another domain"),
        told_of_the_host_that_stays() + "\n"
    );
}

#[test]
fn every_command_that_a_person_types_tells_of_a_host_that_both_name_at_two_domains() {
    for (command, words) in [(SHOW_PEERS, &[][..]), (TEST_SEND, &["ben", "hello"])] {
        let home = home_beside_a_kept_host("moved-typed", |kept| kept);

        let (_output, told) = told_by(&home.asking(command, words));

        assert_told_once_of_the_host_that_stays(&told);
    }
    let home = home_beside_a_kept_host("moved-tail", |kept| kept);
    let tail = home.tail("--debug");
    home.wait_until_traced("start of the observer", ["state.counters", "\"start\""]);
    assert_told_once_of_the_host_that_stays(&tail.told_at_its_end());
}

#[test]
fn a_session_tells_of_a_host_that_both_name_at_two_domains() {
    let home = home_beside_a_kept_host("moved-session", |kept| kept);

    let mut anna = home.session("anna", &[NO_DEBUG]);
    anna.take_a_new_card_as("anna");
    anna.ends_well_once_its_requests_end();

    assert_told_once_of_the_host_that_stays(&anna.standard_error());
}

/// The words of each command that a person types beside the keeper, with a debug file.
const TYPED_WITH_A_DEBUG_FILE: [&[&str]; 3] = [
    &[SHOW_PEERS, KEEPER_OPTION, STAND_IN, "--debug"],
    &[DOCTOR, KEEPER_OPTION, STAND_IN, "--debug"],
    &[
        TEST_SEND,
        KEEPER_OPTION,
        STAND_IN,
        "--debug",
        "ben",
        "hello",
    ],
];

/// What the debug files of the home hold of a keeper that did not tell the network: the verb and the failure of each line.
pub fn failures_in_the_debug_file(home: &Home) -> Vec<(String, String)> {
    let traces = home.trace_texts();
    assert_ne!(traces, Vec::<String>::new());
    assert!(!traces.iter().any(|trace| trace.contains(SENTENCE)));
    traces
        .iter()
        .flat_map(|trace| trace.lines())
        .filter(|line| line.contains("process.keeper_failed"))
        .map(|line| {
            let line: Value = serde_json::from_str(line).unwrap();
            let field = |name: &str| line[name].as_str().unwrap().to_owned();
            (field("verb"), field("failure"))
        })
        .collect()
}

/// The one line that a debug file holds of a keeper that failed so.
pub fn told_of_the_network_as(failure: &str) -> Vec<(String, String)> {
    vec![("network".to_owned(), failure.to_owned())]
}

/// Requires that a person is told neither of a failure of the keeper nor in its words.
#[track_caller]
pub fn assert_says_nothing_of_the_keeper(told: &str) {
    for word in ["keeps your keys", SENTENCE, "there is no network"] {
        assert!(!told.contains(word), "{told}");
    }
}

#[test]
fn a_keeper_that_does_not_tell_the_invited_network_is_told_in_the_debug_file_alone() {
    let (another, _owner) = network_without_a_host();
    for (doing, failure) in [
        (format!("echo '{SENTENCE}' >&2\nexit 3"), "refused"),
        (format!("echo '{SENTENCE}' >&2\nexit 4"), "held"),
        (
            format!("echo '{SENTENCE}' >&2\nexit 7"),
            "it ended with status 7",
        ),
        (never_answering(), NO_ANSWER_IN_TIME),
        (format!("echo '{SENTENCE}'"), "its answer is no network"),
    ] {
        let home = home_invited("failure-traced").with_keeper_doing("network", &doing);

        let (output, told) = told_by(&home.estafette(TYPED_WITH_A_DEBUG_FILE[0]));

        assert_says_nothing_of_the_keeper(&(output + &told));
        assert_eq!(
            failures_in_the_debug_file(&home),
            told_of_the_network_as(failure)
        );
    }
    let home = home_invited("another-traced").with_network(&another);
    home.estafette(TYPED_WITH_A_DEBUG_FILE[0]);
    assert_eq!(failures_in_the_debug_file(&home), []);
}

#[test]
fn a_keeper_that_does_not_have_the_invited_network_is_told_as_refusing_in_the_debug_file_of_every_command()
 {
    for command in TYPED_WITH_A_DEBUG_FILE {
        let home = home_invited("refusal-typed");

        let (output, told) = told_by(&home.estafette(command));

        assert_says_nothing_of_the_keeper(&(output + &told));
        assert_eq!(
            failures_in_the_debug_file(&home),
            told_of_the_network_as("refused"),
            "{command:?}"
        );
    }
    let home = home_invited("refusal-tail");
    let tail = home.tail("--debug");
    home.wait_until_traced("start of the observer", ["state.counters", "\"start\""]);
    assert_says_nothing_of_the_keeper(&tail.told_at_its_end());
    assert_eq!(
        failures_in_the_debug_file(&home),
        told_of_the_network_as("refused")
    );
    let home = home_invited("refusal-session");
    let mut anna = home.session("anna", &["--debug"]);
    anna.call("join", &json!({"name": "anna"}));
    anna.ends_well_once_its_requests_end();
    assert_says_nothing_of_the_keeper(&anna.standard_error());
    assert_eq!(
        failures_in_the_debug_file(&home),
        told_of_the_network_as("refused")
    );
}

#[test]
fn show_peers_goes_by_the_invitation_alone_where_its_keeper_does_not_have_that_network() {
    let home = home_invited("invited-show");

    let shown = home.asking(SHOW_PEERS, &[]);

    assert!(shown.status.success(), "{shown:?}");
    let (output, told) = told_by(&shown);
    assert_eq!(
        (output, told_beside_the_usual_line(&told)),
        (String::new(), String::new())
    );
    assert_asked_alone_for(&["network"], &home);
}

#[test]
fn test_send_goes_by_the_invitation_alone_where_its_keeper_does_not_have_that_network() {
    let home = home_invited("invited-send");

    let sent = home.asking(TEST_SEND, &["ben", "hello"]);

    assert_eq!(sent.status.code(), Some(1));
    assert!(
        told_by(&sent)
            .1
            .contains("No present member has that name, so nothing was sent."),
        "{sent:?}"
    );
    assert_asked_alone_for(&["network", "key operator", "new-key operator"], &home);
}

#[test]
fn tail_goes_by_the_invitation_alone_where_its_keeper_does_not_have_that_network() {
    let home = home_invited("invited-tail");

    let tail = home.tail("--debug");
    home.wait_until_traced("start of the observer", ["state.counters", "\"start\""]);
    let told = tail.told_at_its_end();

    assert_eq!(told.lines().count(), 1, "{told}");
    assert_asked_alone_for(&["network"], &home);
}

/// Requires that the command refuses an invitation that cannot be read with the words and the status it has without a keeper, and asks its keeper for nothing.
fn assert_refuses_an_unreadable_invitation(command: &str, words: &[&str]) {
    let home = Home::empty(&format!("uninvited-{command}"))
        .with_variable(INVITATION_VARIABLE, "come in, all of you");

    let refused = home.asking(command, words);

    assert_eq!(refused.status.code(), Some(USAGE_ERROR_CODE), "{refused:?}");
    let (output, told) = told_by(&refused);
    assert!(told.contains(INVITATION_VARIABLE), "{told}");
    let (output_without_one, told_without_one) = told_by(&home.estafette(&[SHOW_PEERS, NO_DEBUG]));
    assert_eq!(
        (output, lines_holding(&told, INVITATION_VARIABLE)),
        (
            output_without_one,
            lines_holding(&told_without_one, INVITATION_VARIABLE)
        )
    );
    assert_asked_alone_for(&[], &home);
}

#[test]
fn a_session_refuses_an_invitation_that_cannot_be_read_at_its_join_as_without_a_keeper() {
    let home =
        Home::empty("uninvited-mcp").with_variable(INVITATION_VARIABLE, "come in, all of you");
    let mut beside_a_keeper = home.session("beside", &[NO_DEBUG]);
    let mut without_one = home.session_without_a_keeper("without");

    let [told, told_without_one] = [&mut beside_a_keeper, &mut without_one]
        .map(|session| session.call("join", &json!({"name": "anna"})));

    assert_eq!(told["code"], json!("no_network"), "{told}");
    assert!(
        told["message"]
            .as_str()
            .unwrap()
            .contains(INVITATION_VARIABLE),
        "{told}"
    );
    assert_eq!(told, told_without_one);
    assert_asked_alone_for(&[], &home);
}

#[test]
fn doctor_refuses_an_invitation_that_cannot_be_read_as_without_a_keeper() {
    assert_refuses_an_unreadable_invitation(DOCTOR, &[]);
}

#[test]
fn show_peers_refuses_an_invitation_that_cannot_be_read_as_without_a_keeper() {
    assert_refuses_an_unreadable_invitation(SHOW_PEERS, &[]);
}

#[test]
fn test_send_refuses_an_invitation_that_cannot_be_read_as_without_a_keeper() {
    assert_refuses_an_unreadable_invitation(TEST_SEND, &["ben", "hi"]);
}

#[test]
fn tail_refuses_an_invitation_that_cannot_be_read_as_the_others_do() {
    assert_refuses_an_unreadable_invitation(TAIL, &[]);
}

#[test]
fn take_their_keeper_however_it_is_typed_and_no_word_after_the_options_end_for_one() {
    let home = Home::empty("beside-typed");
    let joined = format!("{KEEPER_OPTION}={STAND_IN}");

    let sent = home.estafette(&[TEST_SEND, NO_DEBUG, &joined, "ben", "hello"]);
    assert!(
        told_by(&sent).1.contains("`estafette show-peers --keeper "),
        "{sent:?}"
    );
    assert_eq!(home.times_asked("network"), 1);

    home.make_a_network_beside_the_stand_in();
    let sent = home.estafette(&[TEST_SEND, NO_DEBUG, "local", "ben", "--", KEEPER_OPTION]);
    assert!(
        told_by(&sent).1.contains("`estafette show-peers local`"),
        "{sent:?}"
    );
    assert_eq!(home.times_asked("network"), 1);
}

#[test]
fn pass_the_keepers_refusal_of_a_network_on_and_read_no_file_in_its_place() {
    let home = Home::empty("beside-refused")
        .with_keeper_doing("network", &format!("echo '{SENTENCE}' >&2\nexit 3"));
    home.make_a_network_beside_the_stand_in();

    for (command, words) in [
        (SHOW_PEERS, &[][..]),
        (TAIL, &[]),
        (TEST_SEND, &["ben", "hi"]),
    ] {
        let refused = home.asking(command, words);
        assert_eq!(refused.status.code(), Some(1), "{refused:?}");
        let (output, told) = told_by(&refused);
        assert_eq!(
            (output, lines_holding(&told, SENTENCE)),
            (String::new(), format!("{SENTENCE}\n")),
            "{command}"
        );
    }
    let checked = home.asking(DOCTOR, &[]);
    assert_eq!(checked.status.code(), Some(A_CHECK_FAILED));
    let (output, told) = told_by(&checked);
    assert_eq!(
        (output, told_beside_the_usual_line(&told)),
        (format!("network\tfail\t{SENTENCE}\n"), String::new())
    );
}

#[test]
fn tell_by_the_doctor_of_a_key_that_is_handed_over_by_its_public_key_and_never_ask_for_one() {
    let key = SecretKey::generate();
    let home = Home::empty("beside-handed").with_variable(KEY_VARIABLE, &handed_text_of(&key));

    let (checked, told) = told_by(&home.asking(DOCTOR, &[]));

    assert_eq!(
        checked.lines().nth(1).unwrap(),
        format!(
            "key\tpass\ta session started here is handed its key by `ESTAFETTE_KEY`; its public key is {}",
            render_public_key(&key.public())
        )
    );
    assert_eq!(told_beside_the_usual_line(&told), "");
    assert_eq!(home.times_asked("key"), 0);

    let home = Home::empty("beside-no-key").with_variable(KEY_VARIABLE, "no key at all");
    let (checked, _told) = told_by(&home.asking(DOCTOR, &[]));
    assert!(
        checked.lines().nth(1).unwrap().starts_with("key\tfail\t"),
        "{checked}"
    );
}

#[test]
fn tell_by_the_doctor_that_no_key_was_handed_in_where_the_variable_holds_nothing_or_blanks_alone() {
    for text in NO_KEY_HANDED {
        let home = Home::empty("beside-blank").with_variable(KEY_VARIABLE, text);

        let (checked, told) = told_by(&home.asking(DOCTOR, &[]));

        assert_eq!(checked.lines().nth(1), Some(NO_KEY_HANDED_IN), "{text:?}");
        assert_eq!(told_beside_the_usual_line(&told), "", "{text:?}");
    }
}

#[test]
fn tell_both_refusals_of_a_member_that_is_neither_kept_nor_made() {
    let home = Home::empty("beside-neither")
        .with_keeper_doing("key", "echo 'No operator is kept.' >&2\nexit 3")
        .with_keeper_doing("new-key", "echo 'The safe is full.' >&2\nexit 3");

    let refused = home.asking(TEST_SEND, &["ben", "hello"]);

    assert_eq!(refused.status.code(), Some(1));
    let (output, told) = told_by(&refused);
    assert_eq!(
        (output, lines_holding(&told, "No operator is kept.")),
        (
            String::new(),
            "No operator is kept. The safe is full.\n".to_owned()
        )
    );
}

#[test]
fn tell_once_of_a_keeper_that_gives_no_list_of_members_that_no_session_is_looked_for_and_go_on() {
    let home =
        Home::empty("beside-unlisted").with_keeper_doing(MEMBERS, "echo printed-by-the-keeper");
    let unread = line_of_no_member_read(
        "The program that keeps your keys failed at members: its answer is no list of public keys.",
    );

    let shown = home.asking(SHOW_PEERS, &[]);
    let checked = home.asking(DOCTOR, &[]);
    let sent = home.asking(TEST_SEND, &["ben", "hello"]);
    let tail = home.tail(NO_DEBUG);
    home.wait_until_members_were_taken();

    assert!(shown.status.success(), "{shown:?}");
    let of_the_members = |told: &str| lines_holding(told, "could not be read");
    let (output, told) = told_by(&shown);
    assert_eq!(
        (output, of_the_members(&told)),
        (String::new(), unread.clone())
    );
    assert_eq!(of_the_members(&told_by(&checked).1), unread);
    let (_output, told_of_the_send) = told_by(&sent);
    assert!(told_of_the_send.starts_with(&unread), "{told_of_the_send}");
    assert_eq!(told_of_the_send.matches("could not be read").count(), 1);
    assert_eq!(of_the_members(&tail.told_at_its_end()), unread);
}

#[test]
fn are_refused_the_name_of_a_network_or_a_cards_directory_beside_their_keeper() {
    let home = Home::empty("beside-named");
    for (command, words, refusal) in [
        (DOCTOR, &["local"][..], NAME_BESIDE_THE_KEEPER),
        (SHOW_PEERS, &["local"], NAME_BESIDE_THE_KEEPER),
        (TAIL, &["local"], NAME_BESIDE_THE_KEEPER),
        (
            TEST_SEND,
            &["local", "ben", "hello"],
            WORDS_BESIDE_THE_KEEPER,
        ),
        (
            TEST_SEND,
            &["ben", "hello", "anna"],
            WORDS_BESIDE_THE_KEEPER,
        ),
        (
            TEST_SEND,
            &["ben", "hello", "from", "anna"],
            WORDS_BESIDE_THE_KEEPER,
        ),
        (
            DOCTOR,
            &["--cards-dir", "/tmp"],
            CARDS_DIRECTORY_BESIDE_THE_KEEPER,
        ),
        (
            SHOW_PEERS,
            &["--cards-dir", "/tmp"],
            CARDS_DIRECTORY_BESIDE_THE_KEEPER,
        ),
        (
            TAIL,
            &["--cards-dir", "/tmp"],
            CARDS_DIRECTORY_BESIDE_THE_KEEPER,
        ),
        (
            TEST_SEND,
            &["ben", "hello", "--cards-dir", "/tmp"],
            CARDS_DIRECTORY_BESIDE_THE_KEEPER,
        ),
    ] {
        let refused = home.asking(command, words);

        assert_eq!(refused.status.code(), Some(USAGE_ERROR_CODE), "{refused:?}");
        let (output, told) = told_by(&refused);
        assert_eq!(output, "");
        assert_eq!(told.lines().next(), Some(refusal), "{command}: {told}");
    }
    assert_eq!(home.asked(), Vec::<String>::new());
}
