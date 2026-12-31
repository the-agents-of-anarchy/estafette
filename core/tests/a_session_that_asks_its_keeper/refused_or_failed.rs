//! Each way in which a keeper gives no answer, and what the agent and the person are told of it.

use std::io::{Read, Write};
use std::iter;
use std::os::unix::process::CommandExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::process::{Child, Stdio};

use super::staying_in_its_network::MEMBERS_NOT_READ;
use super::*;
use crate::join_again_once_put_right::JOIN_AGAIN_ONCE_PUT_RIGHT;
use crate::tools_that_need_a_name::calls_that_need_a_name;

/// A sentence that no program of estafette writes.
pub const SENTENCE: &str = "The key of anna lies in the other safe.";
/// What no failing keeper's text may bring to the agent.
pub const PRINTED: &str = "printed-by-the-keeper";
/// How many characters of a sentence are passed on.
const SENTENCE_MAX_CHARACTERS: usize = 1000;
/// How it is told of a keeper whose time to answer ran out.
pub const NO_ANSWER_IN_TIME: &str = "it gave no answer within 5 seconds";
/// How it is told of a keeper that nobody waits for any longer.
pub const GIVEN_UP: &str = "it was given up before it answered";
/// What a keeper does that prints the network written beside it.
const GIVES_THE_NETWORK_WRITTEN_THERE: &str = "cat \"$STAND_IN/network.text\"";
/// What a keeper does that says that a living session holds what it is asked for.
const HOLDING: &str = "echo 'held' >&2\nexit 4";
/// How long the keeper has for one answer.
const ANSWERS_WITHIN: Duration = Duration::from_secs(5);
/// How long a session asks at its start for a name that is in use.
const ASKS_FOR: Duration = Duration::from_secs(30);
/// What a keeper does that starts a child, which holds its standard streams open, writes down its process id beside those of its earlier runs and goes on, the child reading what nobody writes, since GNU `tail -f` ends by itself once nobody reads its output.
const STARTS_A_CHILD: &str = "[ -p \"$STAND_IN/silence\" ] || mkfifo \"$STAND_IN/silence\"\ncat <> \"$STAND_IN/silence\" &\necho $! >> \"$STAND_IN/children\"";
/// What a keeper does that stays as long as it is asked to hold a key.
const STAYS: &str = "exec cat > /dev/null";
/// Each way in which a keeper that ends without an answer fails, with how that is told.
pub const FAILINGS: [(&str, &str); 5] = [
    ("exit 7", "it ended with status 7"),
    ("exit 2", "it ended with status 2"),
    ("kill -KILL $$", "it was ended by SIGKILL"),
    ("exit 3", "it ended with status 3 and did not say why"),
    ("exit 4", "it ended with status 4 and did not say why"),
];

/// The words of the contract for a keeper that failed so at the verb.
pub fn told_of_a_failing(verb: &str, failing: &str) -> String {
    format!("The program that keeps your keys failed at {verb}: {failing}.")
}

/// What a session tells its agent that joins as anna, with a keeper that does what the lines say at the verb.
fn told_of_a_join(tag: &str, verb: &str, lines: &str) -> Value {
    let home = Home::empty(tag).with_keeper_doing(verb, lines);
    let mut anna = home.session("anna", &[NO_DEBUG]);
    let told = anna.call("join", &json!({"name": "anna", "new": verb == "new-key"}));
    assert_eq!(home.times_asked(&format!("{verb} anna")), 1);
    told
}

/// What a keeper does that prints the text without a line end.
fn printing(text: &str) -> String {
    format!("printf '%s' '{text}'")
}

/// What a keeper does that refuses with the sentence.
fn refusing() -> String {
    format!("echo '{SENTENCE}' >&2\nexit 3")
}

/// What a keeper does that starts a child and never answers.
pub fn never_answering() -> String {
    format!("{STARTS_A_CHILD}\nwait")
}

impl Home {
    /// The process ids that the runs of the keeper wrote down: their children's, and their own where their lines say so.
    pub fn processes_written_down(&self) -> Vec<String> {
        fs::read_to_string(self.of_the_keeper().join("children"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// Waits until a run of the keeper that never answers has started its child.
    pub fn wait_until_the_keeper_is_silent(&self) {
        found_in_time("child of the keeper", || {
            (!self.processes_written_down().is_empty()).then_some(())
        });
    }

    /// Requires a keeper that never answers to have started a child, and waits until none of its children runs.
    pub fn assert_every_child_ends(&self) {
        let children = self.processes_written_down();
        assert!(!children.is_empty(), "the keeper started no child");
        wait_until_none_runs("end of the keeper's children", &children);
    }

    /// The process id of the one child that the keeper started.
    fn child_of_the_keeper(&self) -> String {
        let [process_id] = self.processes_written_down().try_into().unwrap();
        process_id
    }
}

/// Whether one of the processes runs, one that has ended and waits to be reaped being none.
pub fn any_runs(processes: &[String]) -> bool {
    let running = running_processes(PROCESS_STATUS_PROGRAM).unwrap();
    processes
        .iter()
        .any(|process| running.contains_key(&Pid::from_raw(process.parse().unwrap())))
}

/// Waits until none of the processes runs, failing with what was awaited.
fn wait_until_none_runs(awaited: &str, processes: &[String]) {
    found_in_time(awaited, || (!any_runs(processes)).then_some(()));
}

#[test]
fn passes_a_refusal_on_word_for_word_under_the_code_of_its_verb() {
    let refusing = |status| {
        format!(
            "{}\necho '{SENTENCE}' >&2\necho '{PRINTED}' >&2\nexit {status}",
            printing(PRINTED)
        )
    };

    for (verb, status, code) in [
        ("key", 3, "name_unknown"),
        ("new-key", 3, "card_not_created"),
        ("key", 4, "name_in_use"),
        ("new-key", 4, "name_in_use"),
    ] {
        let told = told_of_a_join("refused", verb, &refusing(status));

        assert_eq!(told, failure(code, SENTENCE), "{verb} {status}");
    }
}

#[test]
fn cuts_a_sentence_that_goes_on_and_on() {
    let endless = "ä".repeat(SENTENCE_MAX_CHARACTERS * 3);

    let told = told_of_a_join("endless", "key", &format!("echo '{endless}' >&2\nexit 3"));

    let message = told["message"].as_str().unwrap();
    assert_eq!(message, "ä".repeat(SENTENCE_MAX_CHARACTERS));
}

#[test]
fn tells_of_a_keeper_that_failed_by_its_verb_and_its_end_and_never_by_what_it_printed() {
    for verb in ["key", "new-key"] {
        for (ending, failing) in FAILINGS {
            let says_why = !failing.ends_with("why");
            let on_errors = if says_why {
                format!("echo '{PRINTED}' >&2\n")
            } else {
                String::new()
            };

            let told = told_of_a_join(
                "failed",
                verb,
                &format!("{}\n{on_errors}{ending}", printing(PRINTED)),
            );

            assert_eq!(
                told,
                failure("keeper_failed", &told_of_a_failing(verb, failing))
            );
        }
    }
}

#[test]
fn tells_at_once_that_an_answer_is_no_key_whether_its_keeper_stays_or_ends() {
    let secret_key = SecretKey::generate();
    let line = printed_key(&secret_key);
    let key = line.trim_end();
    let digits_alone = render_secret_key(&secret_key);
    let public_key = render_public_key(&secret_key.public());
    let refusing = format!("echo '{SENTENCE}' >&2\nexit 3");
    for verb in ["key", "new-key"] {
        for (first_line, then) in [
            (PRINTED, STAYS),
            (PRINTED, "exit 0"),
            (PRINTED, "exit 7"),
            (PRINTED, &refusing),
            ("", STAYS),
            (digits_alone.trim_end(), STAYS),
            (digits_alone.trim_end(), "exit 0"),
            (&public_key, STAYS),
            (&public_key, "exit 0"),
            (&key.chars().skip(1).collect::<String>(), STAYS),
            (&format!("{key}0"), STAYS),
            (&format!("{key} "), STAYS),
            (&format!(" {key}"), STAYS),
            (&key.repeat(100), STAYS),
        ] {
            let asked = Instant::now();

            let told = told_of_a_join("nokey", verb, &format!("echo '{first_line}'\n{then}"));

            assert_eq!(
                told,
                failure(
                    "keeper_failed",
                    &told_of_a_failing(verb, "its answer is no key")
                ),
                "{} characters, {then}",
                first_line.len()
            );
            assert!(asked.elapsed() < ANSWERS_WITHIN, "{:?}", asked.elapsed());
        }
        for ends_without_a_line in ["exit 0".to_owned(), printing(PRINTED), printing(key)] {
            assert_eq!(
                told_of_a_join("noline", verb, &ends_without_a_line),
                failure(
                    "keeper_failed",
                    &told_of_a_failing(verb, "its answer is no key")
                )
            );
        }
    }
}

#[test]
fn ends_a_keeper_that_tells_without_end_and_gives_no_answer_within_5_seconds() {
    for endless in ["exec yes >&2", "exec tr '\\0' 'x' < /dev/zero"] {
        let home = Home::empty("endless-text").with_keeper_doing("key", endless);
        let mut anna = home.session("anna", &[NO_DEBUG]);
        let asked = Instant::now();

        let told = anna.call("join", &json!({"name": "anna"}));

        let waited = asked.elapsed();
        assert_eq!(
            told,
            failure(
                "keeper_failed",
                &told_of_a_failing("key", NO_ANSWER_IN_TIME)
            ),
            "{endless}"
        );
        assert!(
            waited >= ANSWERS_WITHIN && waited < ANSWERS_WITHIN * 2,
            "{waited:?}"
        );
    }
}

#[test]
fn waits_5_seconds_for_the_end_of_the_line_that_a_key_is_printed_on() {
    let line = printed_key(&SecretKey::generate());
    let asked = Instant::now();

    let told = told_of_a_join(
        "unended",
        "key",
        &format!("{}\n{STAYS}", printing(line.trim_end())),
    );

    assert_eq!(
        told,
        failure(
            "keeper_failed",
            &told_of_a_failing("key", NO_ANSWER_IN_TIME)
        )
    );
    assert!(asked.elapsed() >= ANSWERS_WITHIN, "{:?}", asked.elapsed());
}

#[test]
fn passes_a_refusal_on_though_the_keeper_leaves_a_child_that_holds_its_streams_open() {
    let home = Home::empty("left-key").with_keeper_doing(
        "key",
        &format!("{STARTS_A_CHILD}\necho '{SENTENCE}' >&2\nexit 3"),
    );
    let mut anna = home.session("anna", &[NO_DEBUG]);

    let told = anna.call("join", &json!({"name": "anna"}));

    let left = home.child_of_the_keeper();
    assert_eq!(told, failure("name_unknown", SENTENCE));
    assert!(any_runs(&[left]), "the keeper's child was ended");
}

#[test]
fn passes_a_refusal_on_though_the_keeper_leaves_a_child_that_tells_without_end() {
    let told = told_of_a_join(
        "left-telling",
        "key",
        &format!("echo '{SENTENCE}' >&2\nyes >&2 &\nexit 3"),
    );

    assert_eq!(told, failure("name_unknown", SENTENCE));
}

#[test]
fn serves_the_network_that_its_keeper_prints_though_it_leaves_a_child_that_holds_its_streams_open()
{
    let (network, _owner) = network_without_a_host();
    let home = Home::empty("left-net").with_network(&network);
    home.have_the_keeper_do(
        "network",
        &format!("{STARTS_A_CHILD}\ncat \"$STAND_IN/network.text\""),
    );

    let mut anna = home.session("anna", &[NO_DEBUG]);
    anna.take_a_new_card_as("anna");
    let left = home.child_of_the_keeper();

    assert!(any_runs(&[left]), "the keeper's child was ended");
}

#[test]
fn ends_a_keeper_that_gives_no_answer_within_5_seconds_with_its_children() {
    let home = Home::empty("silent").with_keeper_doing("key", &never_answering());
    let mut anna = home.session("anna", &[NO_DEBUG]);
    let asked = Instant::now();

    let told = anna.call("join", &json!({"name": "anna"}));

    let waited = asked.elapsed();
    assert_eq!(
        told,
        failure(
            "keeper_failed",
            &told_of_a_failing("key", NO_ANSWER_IN_TIME)
        )
    );
    assert!(
        waited >= ANSWERS_WITHIN && waited < ANSWERS_WITHIN * 2,
        "{waited:?}"
    );
    home.assert_every_child_ends();
    assert_eq!(anna.call("peers", &json!({})), told);
}

#[test]
fn takes_the_key_of_the_first_line_and_reads_past_all_that_its_keeper_goes_on_to_print() {
    const TELLS_MORE_THAN_A_PIPE_HOLDS: &str = "cat \"$STAND_IN/key.text\"\nhead -c 2000000 /dev/zero\nhead -c 2000000 /dev/zero >&2\necho > \"$STAND_IN/told-all\"\nexec cat > /dev/null";
    let home = Home::empty("goes-on")
        .with_keeper_doing("key", TELLS_MORE_THAN_A_PIPE_HOLDS)
        .with_key(&SecretKey::generate());
    let mut anna = home.session("anna", &[NO_DEBUG]);

    anna.join_as("anna");

    found_in_time("end of all that the keeper tells", || {
        home.of_the_keeper().join("told-all").exists().then_some(())
    });
    assert_eq!(told_beside_the_usual_line(&anna.standard_error()), "");
}

#[test]
fn is_told_by_every_tool_why_its_keeper_gives_no_network() {
    let (network, _owner) = network_without_a_host();
    let whole = network.validated_text(Path::new("the network")).unwrap();
    let with_no_owner = whole.replace(&network.owner, &format!("02{}", "0".repeat(62)));
    let refused = format!("echo '{SENTENCE}' >&2\necho '{PRINTED}' >&2\nexit 3");
    let printing = |ending: &str| format!("echo '{PRINTED}'\necho '{PRINTED}' >&2\n{ending}");
    for (lines, told) in [
        (refused, SENTENCE.to_owned()),
        (
            printing("exit 7"),
            told_of_a_failing("network", "it ended with status 7"),
        ),
        (
            printing("kill -KILL $$"),
            told_of_a_failing("network", "it was ended by SIGKILL"),
        ),
        (
            printing("exit 0"),
            told_of_a_failing("network", "its answer is no network"),
        ),
        (
            format!("echo '{with_no_owner}'"),
            told_of_a_failing("network", "its answer is no network"),
        ),
        (
            format!("echo 'name = \"The Office\"\n{whole}'"),
            told_of_a_failing("network", "its answer is no network"),
        ),
        (
            never_answering(),
            told_of_a_failing("network", NO_ANSWER_IN_TIME),
        ),
    ] {
        let home = Home::empty("nonet").with_keeper_doing("network", &lines);

        let mut anna = home.session("anna", &[NO_DEBUG]);

        for (tool, arguments) in
            iter::once(("join", json!({"name": "anna"}))).chain(calls_that_need_a_name())
        {
            assert_eq!(
                anna.call(tool, &arguments),
                failure("keeper_failed", &told),
                "{tool}"
            );
        }
        assert_eq!(home.asked(), ["network"]);
        assert_eq!(anna.standard_error(), "");
    }
}

#[test]
fn tells_of_a_keeper_that_is_not_there() {
    let home = Home::empty("nobody");
    let missing = home.root.join("no-keeper");

    let arguments = ["mcp", NO_DEBUG, KEEPER_OPTION, missing.to_str().unwrap()];
    let mut anna = home.started("anna", home.command(Path::new(ESTAFETTE), &arguments));

    let told = anna.call("join", &json!({"name": "anna"}));

    assert_eq!(
        told,
        failure(
            "keeper_failed",
            &told_of_a_failing(
                "network",
                "it could not be started: No such file or directory (os error 2)"
            )
        )
    );
}

#[test]
fn asks_again_at_its_start_after_a_name_in_use_until_it_is_free() {
    const IN_USE_TWICE: &str = "if [ \"$(grep -c '^key anna$' \"$STAND_IN/asked\")\" -le 2 ]; then\necho 'held' >&2\nexit 4\nfi\ncat \"$STAND_IN/key.text\"\nexec cat > /dev/null";
    let home = Home::empty("again")
        .with_keeper_doing("key", IN_USE_TWICE)
        .with_key(&SecretKey::generate());
    let mut anna = home.session("anna", &[NO_DEBUG, NAME_OPTION, "anna"]);

    let listed = anna.call("peers", &json!({}));

    assert_eq!(listed["you"], json!("anna"), "{listed}");
    assert_eq!(home.times_asked("key anna"), 3);
    assert_eq!(told_beside_the_usual_line(&anna.standard_error()), "");
}

#[test]
fn gives_a_name_in_use_up_30_seconds_after_its_start_and_tells_the_keepers_sentence() {
    const NOT_JOINED_AT_THE_START: &str = "did not join as ";
    let home =
        Home::empty("given-up").with_keeper_doing("key", &format!("echo '{SENTENCE}' >&2\nexit 4"));
    let started = Instant::now();
    let mut anna = home.session("anna", &[NO_DEBUG, NAME_OPTION, "anna"]);

    let meanwhile = anna.call("peers", &json!({}));
    let mut told = meanwhile.clone();
    while !told.to_string().contains(SENTENCE) {
        assert!(started.elapsed() < ASKS_FOR * 2, "{told}");
        told = anna.call("peers", &json!({}));
    }
    let gave_up = started.elapsed();

    assert_eq!(meanwhile["code"], json!("not_joined"));
    assert!(gave_up >= ASKS_FOR, "{gave_up:?}");
    assert_eq!(
        lines_told_with(&anna, NOT_JOINED_AT_THE_START),
        format!("did not join as anna at the start: {SENTENCE}\n")
    );
    let asked = home.times_asked("key anna");
    assert!((2..=300).contains(&asked), "{asked} times");
}

#[test]
fn tells_no_more_of_a_name_given_up_at_its_start_once_a_join_that_makes_a_member_took_over() {
    const CALLS_THAT_WAIT_WHILE_IT_ASKS: usize = 2;
    let home = Home::empty("taken-over")
        .with_keeper_doing("key", HOLDING)
        .with_keeper_doing("new-key", HOLDING);
    let mut anna = home.session("anna", &[NO_DEBUG, NAME_OPTION, "anna"]);
    for _call in 0..CALLS_THAT_WAIT_WHILE_IT_ASKS {
        assert_eq!(anna.call("peers", &json!({}))["code"], json!("not_joined"));
    }
    found_in_time("line of the name given up", || {
        (!anna.standard_error().is_empty()).then_some(())
    });

    let in_use = anna.call("join", &json!({"name": "ben", "new": true}));
    let listed = anna.call("peers", &json!({}));

    assert_eq!(in_use, failure("name_in_use", "held"));
    assert_eq!(
        listed,
        failure("not_joined", "Join first, with the name you were given.")
    );
}

#[test]
fn joins_its_agent_with_the_join_at_its_start_once_a_name_that_was_in_use_is_its_own() {
    const IN_USE_ONCE: &str = "if [ \"$(grep -c '^key anna$' \"$STAND_IN/asked\")\" -le 1 ]; then\necho 'held' >&2\nexit 4\nfi\ncat \"$STAND_IN/key.text\"\nexec cat > /dev/null";
    let home = Home::empty("its-own")
        .with_keeper_doing("key", IN_USE_ONCE)
        .with_key(&SecretKey::generate());
    let mut anna = home.session("anna", &[NO_DEBUG, NAME_OPTION, "anna"]);
    let listed_once_joined = anna.call("peers", &json!({}));

    anna.join_as("anna");

    assert_eq!(
        listed_once_joined["you"],
        json!("anna"),
        "{listed_once_joined}"
    );
    assert_eq!(home.times_asked("key anna"), 2);
}

#[test]
fn tells_its_agent_at_once_that_the_name_it_asks_for_at_its_start_is_in_use_and_goes_on_asking() {
    const IN_USE_UNTIL_TOLD: &str = "if [ -f \"$STAND_IN/free\" ]; then\ncat \"$STAND_IN/key.text\"\nexec cat > /dev/null\nfi\necho 'held' >&2\nexit 4";
    let home = Home::empty("at-once")
        .with_keeper_doing("key", IN_USE_UNTIL_TOLD)
        .with_key(&SecretKey::generate());
    let mut anna = home.session("anna", &[NO_DEBUG, NAME_OPTION, "anna"]);
    let asked = Instant::now();

    let told = anna.call("join", &json!({"name": "anna"}));
    let waited = asked.elapsed();
    fs::write(home.of_the_keeper().join("free"), "").unwrap();
    let listed = anna.call("peers", &json!({}));

    assert_eq!(told, failure("name_in_use", "held"));
    assert!(waited < ANSWERS_WITHIN, "{waited:?}");
    assert_eq!(listed["you"], json!("anna"), "{listed}");
}

/// The first run of a keeper asked the words does what the lines say, and every later one what the others say.
pub fn first_and_then(asked: &str, first: &str, then: &str) -> String {
    format!(
        "if [ \"$(grep -c '^{asked}$' \"$STAND_IN/asked\")\" -le 1 ]; then\n{first}\nfi\n{then}"
    )
}

#[test]
fn asks_again_at_its_start_for_a_network_and_a_key_that_are_late_fail_or_are_held() {
    let (network, _owner) = network_without_a_host();
    for at_first in [HOLDING, "exit 7", &never_answering()] {
        let home = Home::empty("asked-again")
            .with_network(&network)
            .with_key(&SecretKey::generate());
        for (verb, asked, then) in [
            ("network", "network", GIVES_THE_NETWORK_WRITTEN_THERE),
            ("key", "key anna", GIVES_THE_KEY_WRITTEN_THERE),
        ] {
            home.have_the_keeper_do(verb, &first_and_then(asked, at_first, then));
        }
        let mut anna = home.session("anna", &[NO_DEBUG, NAME_OPTION, "anna"]);

        found_in_time("member of its own at the start", || {
            (home.times_asked(MEMBERS) >= 1).then_some(())
        });

        assert_eq!(anna.call("peers", &json!({}))["you"], json!("anna"));
        assert_eq!(
            home.asked_but_for_members(),
            ["network", "network", "key anna", "key anna"]
        );
        assert_eq!(told_beside_the_usual_line(&anna.standard_error()), "");
    }
}

/// What the tools but `join` tell of a session whose join at its start as anna its keeper refused.
fn told_of_a_start_refused(refusal: &str) -> Value {
    failure(
        "not_joined",
        &format!(
            "This session was started to join as anna and did not: {refusal} {JOIN_AGAIN_ONCE_PUT_RIGHT}"
        ),
    )
}

#[test]
fn asks_once_at_its_start_for_what_its_keeper_refuses_tells_it_at_once_to_every_call_and_leaves_join_to_its_agent()
 {
    let (network, _owner) = network_without_a_host();
    let told_to_every_call = told_of_a_start_refused(SENTENCE);
    for (verb, asked) in [("network", "network"), ("key", "key anna")] {
        let home = Home::empty("not-again")
            .with_network(&network)
            .with_keeper_doing(verb, &refusing());
        let started = Instant::now();
        let mut anna = home.session("anna", &[NO_DEBUG, NAME_OPTION, "anna"]);

        let told = [(); 2].map(|()| anna.call("peers", &json!({})));
        let waited = started.elapsed();
        let said = anna.standard_error();
        let times_asked = home.times_asked(asked);
        home.have_the_keeper_do("network", GIVES_THE_NETWORK_WRITTEN_THERE);
        anna.take_a_new_card_as("anna");

        assert_eq!(told, [(); 2].map(|()| told_to_every_call.clone()), "{verb}");
        assert!(waited < ANSWERS_WITHIN, "{verb}: {waited:?}");
        assert_eq!(times_asked, 1, "{verb}");
        assert_eq!(
            said,
            format!("did not join as anna at the start: {SENTENCE}\n"),
            "{verb}"
        );
    }
}

/// What a session whose join at its start as anna goes on tells of its keeper that has not handed over what it was asked for.
fn told_while_its_keeper_is_asked_again(refusal: &str) -> Value {
    failure(
        "keeper_failed",
        &format!(
            "This session has not joined yet: it is joining as anna, the name it was started with, and asks its keeper again for 30 seconds from its start. Call this again shortly. {refusal}"
        ),
    )
}

#[test]
fn says_that_it_is_joining_while_the_join_at_its_start_goes_on_asking_a_keeper_that_fails_or_says_held()
 {
    let (network, _owner) = network_without_a_host();
    let failing_at = |verb| told_of_a_failing(verb, "it ended with status 7");
    for (verb, does, told_to_a_join, told_to_a_call) in [
        (
            "network",
            "exit 7",
            failure("keeper_failed", &failing_at("network")),
            told_while_its_keeper_is_asked_again(&failing_at("network")),
        ),
        (
            "key",
            "exit 7",
            failure("keeper_failed", &failing_at("key")),
            told_while_its_keeper_is_asked_again(&failing_at("key")),
        ),
        (
            "network",
            HOLDING,
            failure("keeper_failed", "held"),
            told_while_its_keeper_is_asked_again("held"),
        ),
        (
            "key",
            HOLDING,
            failure("name_in_use", "held"),
            failure(
                "not_joined",
                "This session has not joined yet: it was started to join as anna and found that name in use by another running session, as one that was just closed keeps it until it ends. It joins once the name is free, and asks for 30 seconds from its start. Call this again shortly, or call `join` with another name.",
            ),
        ),
    ] {
        let home = Home::empty("goes-on-asking")
            .with_network(&network)
            .with_keeper_doing(verb, does);
        let mut anna = home.session("anna", &[NO_DEBUG, NAME_OPTION, "anna"]);
        let asked = Instant::now();

        let joining = anna.call("join", &json!({"name": "anna"}));
        let waited = asked.elapsed();
        let listed = anna.call("peers", &json!({}));

        assert_eq!(joining, told_to_a_join);
        assert!(waited < ANSWERS_WITHIN, "{verb}: {waited:?}");
        assert_eq!(listed, told_to_a_call);
        assert_eq!(anna.standard_error(), "");
    }
}

/// A session of the home, started without a name, that its keeper failed to give the network at its first join, as every call was then told.
fn kept_out_once_by_a_network_that_failed(home: &Home) -> Session {
    let failing = failure(
        "keeper_failed",
        &told_of_a_failing("network", "it ended with status 7"),
    );
    home.have_the_keeper_do(
        "network",
        &first_and_then("network", "exit 7", GIVES_THE_NETWORK_WRITTEN_THERE),
    );
    let mut anna = home.session("anna", &[NO_DEBUG]);
    let joining = anna.call("join", &json!({"name": "anna"}));
    let listed = anna.call("peers", &json!({}));
    assert_eq!([&joining, &listed], [&failing; 2]);
    anna
}

#[test]
fn is_told_no_more_of_a_network_that_failed_once_a_later_join_has_it_and_finds_its_name_in_use() {
    let (network, _owner) = network_without_a_host();
    let home = Home::empty("over")
        .with_network(&network)
        .with_keeper_doing("key", HOLDING);
    let mut anna = kept_out_once_by_a_network_that_failed(&home);

    let in_use = anna.call("join", &json!({"name": "anna"}));
    let listed = anna.call("peers", &json!({}));

    assert_eq!(in_use, failure("name_in_use", "held"));
    assert_eq!(
        listed,
        failure("not_joined", "Join first, with the name you were given.")
    );
}

#[test]
fn is_told_by_every_call_what_its_last_join_was_refused_for_until_one_succeeds() {
    let (network, _owner) = network_without_a_host();
    let home = Home::empty("stands")
        .with_network(&network)
        .with_keeper_doing("key", &refusing());
    let mut anna = kept_out_once_by_a_network_that_failed(&home);

    let refused = anna.call("join", &json!({"name": "anna"}));
    let told = [(); 2].map(|()| anna.call("peers", &json!({})));
    let no_name = anna.call("join", &json!({"name": "No Name"}));
    let told_after_it = anna.call("peers", &json!({}));
    anna.take_a_new_card_as("anna");

    assert_eq!(refused, failure("name_unknown", SENTENCE));
    assert_eq!([&told[0], &told[1], &told_after_it], [&refused; 3]);
    assert_eq!(no_name["code"], json!("bad_request"), "{no_name}");
    assert_eq!(anna.call("peers", &json!({}))["you"], json!("anna"));
}

#[test]
fn makes_a_new_member_though_the_join_at_its_start_still_asks_for_the_kept_one() {
    let home = Home::empty("new-first").with_keeper_doing("key", &never_answering());
    let mut anna = home.session("anna", &[NO_DEBUG, NAME_OPTION, "anna"]);
    home.wait_until_the_keeper_is_silent();
    let asked = Instant::now();

    anna.take_a_new_card_as("anna");

    assert!(
        asked.elapsed() < ANSWERS_WITHIN + Duration::from_secs(4),
        "{:?}",
        asked.elapsed()
    );
    assert_eq!(
        home.asked_but_for_members(),
        ["network", "key anna", "network", "new-key anna"]
    );
    home.assert_every_child_ends();
}

/// What a session writes to standard error once its keeper failed so at `members` after it had told some.
fn line_of_members_unread(told: &str) -> String {
    format!("{MEMBERS_NOT_READ}{told}\n")
}

/// Requires a member whose keeper does what the lines say at `members` to go on and to tell the person so in one line.
fn assert_goes_on_and_says_once(tag: &str, lines: &str, told: &str) {
    let home = Home::empty(tag).with_keeper_doing(MEMBERS, lines);
    let mut anna = home.session("anna", &[NO_DEBUG]);
    anna.take_a_new_card_as("anna");

    home.wait_until_members_were_taken();

    assert_eq!(
        lines_told_with(&anna, NO_MEMBER_READ),
        line_of_no_member_read(told)
    );
    assert_eq!(anna.call("peers", &json!({}))["you"], json!("anna"));
    anna.ends_well_once_its_requests_end();
}

#[test]
fn goes_on_and_says_once_that_its_keeper_failed_at_the_keys_of_its_members_however_it_ended() {
    let failed = |failing: &str| told_of_a_failing(MEMBERS, failing);
    let mut cases: Vec<(String, String)> = FAILINGS
        .into_iter()
        .map(|(ending, failing)| (ending.to_owned(), failed(failing)))
        .collect();
    cases.extend([3, 4].map(|status| {
        let refusing = format!("echo '{PRINTED}'\necho '{SENTENCE}' >&2\nexit {status}");
        (refusing, SENTENCE.to_owned())
    }));
    cases.push((never_answering(), failed(NO_ANSWER_IN_TIME)));

    std::thread::scope(|scope| {
        for (place, (lines, told)) in cases.iter().enumerate() {
            scope.spawn(move || {
                assert_goes_on_and_says_once(&format!("unread-{place}"), lines, told);
            });
        }
    });
}

#[test]
fn goes_on_where_its_keeper_is_not_there_any_more_when_it_asks_for_the_keys_of_its_members() {
    let home = Home::empty("gone");
    let keeper = home.root.join("a-keeper");
    fs::copy(STAND_IN, &keeper).unwrap();
    let arguments = ["mcp", NO_DEBUG, KEEPER_OPTION, keeper.to_str().unwrap()];
    let mut anna = home.started("anna", home.command(Path::new(ESTAFETTE), &arguments));
    anna.take_a_new_card_as("anna");
    home.wait_until_members_were_taken();

    fs::rename(&keeper, home.root.join("elsewhere")).unwrap();
    let said = found_in_time("line of the keeper that is gone", || {
        Some(lines_told_with(&anna, MEMBERS_NOT_READ)).filter(|said| said.ends_with('\n'))
    });

    assert_eq!(
        said,
        line_of_members_unread(&told_of_a_failing(
            MEMBERS,
            "it could not be started: No such file or directory (os error 2)"
        ))
    );
    assert_eq!(anna.call("peers", &json!({}))["you"], json!("anna"));
}

#[test]
fn finds_the_members_whose_keys_it_was_last_given_though_its_keeper_failed_since() {
    let home = Home::empty("last-given")
        .with_variable(KEY_VARIABLE, &handed_text_of(&SecretKey::generate()));
    let mut maker = home.session_past_the_stand_in("maker");
    maker.take_a_new_card_as("ben");
    maker.ends_well_once_its_requests_end();
    let mut anna = home.session("anna", &[NO_DEBUG]);
    anna.join_as("anna");
    home.wait_until_members_were_taken();
    home.have_the_keeper_do(MEMBERS, "exit 7");
    home.wait_until_members_were_taken();

    let mut ben = home.session_past_the_stand_in("ben");
    ben.join_as("ben");

    assert_deliver_both_ways((&mut anna, "anna"), (&mut ben, "ben"));
    assert_eq!(
        lines_told_with(&anna, MEMBERS_NOT_READ),
        line_of_members_unread(&told_of_a_failing(MEMBERS, "it ended with status 7"))
    );
}

#[test]
fn carries_messages_and_ends_well_while_its_keeper_gives_no_answer_for_the_keys_of_its_members() {
    let home = Home::empty("silent-members").with_keeper_doing(MEMBERS, &never_answering());
    let mut anna = home.session("anna", &[NO_DEBUG]);
    anna.take_a_new_card_as("anna");
    let mut ben = home.session_past_the_stand_in("ben");
    ben.take_a_new_card_as("ben");

    assert_deliver_both_ways((&mut anna, "anna"), (&mut ben, "ben"));
    anna.ends_well_once_its_requests_end();

    home.assert_every_child_ends();
}

/// What a keeper does that writes down the process ids of its first process and of the one that runs its lines, beside those of their children.
const WRITES_ITSELF_DOWN: &str = "{ echo $$; sh -c 'echo $PPID'; } >> \"$STAND_IN/children\"";
/// The processes that a keeper writes down: its first and the one that runs its lines.
const KEEPER_AND_ITS_LINES: usize = 2;
/// The processes that a keeper with a child writes down: its first, the one that runs its lines and that child.
const KEEPER_ITS_LINES_AND_THEIR_CHILD: usize = 3;
/// What a test says that fails while processes of its keeper run.
const FAILED_FIRST: &str = "the test failed first";

/// Starts a session that asks its keeper for the key of anna at its start.
fn asking_for_a_key(home: &Home) -> Session {
    home.session("anna", &[NO_DEBUG, NAME_OPTION, "anna"])
}

/// Starts a session that has joined as a new member and so asks its keeper for the keys of its members.
fn asking_for_members(home: &Home) -> Session {
    let mut anna = home.session("anna", &[NO_DEBUG]);
    anna.take_a_new_card_as("anna");
    anna
}

/// Requires the processes that a keeper doing the lines at the verb writes down, at least so many of them, to run no longer once the test that started its session has failed while the last of them ran.
fn assert_ended_with_a_failed_test(
    tag: &str,
    verb: &str,
    start: fn(&Home) -> Session,
    lines: &str,
    processes: usize,
) {
    let mut started = Vec::new();

    let failed = catch_unwind(AssertUnwindSafe(|| {
        let home =
            Home::empty(tag).with_keeper_doing(verb, &format!("{WRITES_ITSELF_DOWN}\n{lines}"));
        let _anna = start(&home);
        started = found_in_time("processes of the keeper", || {
            Some(home.processes_written_down()).filter(|written| {
                written.len() >= processes
                    && written
                        .last()
                        .is_some_and(|last| any_runs(std::slice::from_ref(last)))
            })
        });
        std::panic::panic_any(FAILED_FIRST);
    }));

    assert_eq!(
        failed.unwrap_err().downcast_ref::<&str>(),
        Some(&FAILED_FIRST)
    );
    wait_until_none_runs("end of the keeper's processes", &started);
}

/// A run that its home could not end does nothing.
#[test]
fn starts_nothing_in_a_stand_in_that_cannot_write_itself_down() {
    let home = Home::empty("unwritten");
    let record = home.of_the_keeper().join(STAND_IN_RUNS);
    fs::remove_dir(&record).unwrap();

    let ended = home
        .command(Path::new(STAND_IN), &[MEMBERS])
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();
    fs::create_dir(record).unwrap();

    assert!(!ended.status.success(), "{ended:?}");
    assert_eq!(home.asked(), Vec::<String>::new());
}

/// A shell that waits for its child, and that child, end with the test.
#[test]
fn ends_a_keeper_that_never_answers_and_its_child_with_a_test_that_failed() {
    assert_ended_with_a_failed_test(
        "failed-silent",
        "key",
        asking_for_a_key,
        &never_answering(),
        KEEPER_ITS_LINES_AND_THEIR_CHILD,
    );
}

/// A keeper that the end of its input does not reach ends with the test.
#[test]
fn ends_a_keeper_that_waits_for_no_input_with_a_test_that_failed() {
    assert_ended_with_a_failed_test(
        "failed-tail",
        "key",
        asking_for_a_key,
        "exec tail -f /dev/null",
        KEEPER_AND_ITS_LINES,
    );
}

/// A keeper that waits to be told by the test ends with it.
#[test]
fn ends_a_keeper_that_waits_to_be_told_with_a_test_that_failed() {
    const WAITS_TO_BE_TOLD: &str = "mkfifo \"$STAND_IN/told\"\nread -r told < \"$STAND_IN/told\"";

    assert_ended_with_a_failed_test(
        "failed-told",
        "key",
        asking_for_a_key,
        WAITS_TO_BE_TOLD,
        KEEPER_AND_ITS_LINES,
    );
}

/// A child whose keeper has ended ends with the test.
#[test]
fn ends_the_child_that_its_keeper_left_behind_with_a_test_that_failed() {
    let leaves_a_child = format!("{STARTS_A_CHILD}\nexit 3");

    assert_ended_with_a_failed_test(
        "failed-left",
        "key",
        asking_for_a_key,
        &leaves_a_child,
        KEEPER_ITS_LINES_AND_THEIR_CHILD,
    );
}

/// A keeper that never answers for the keys of the members ends with the test, and its child.
#[test]
fn ends_a_keeper_that_never_answers_for_the_keys_of_its_members_with_a_test_that_failed() {
    assert_ended_with_a_failed_test(
        "failed-members",
        MEMBERS,
        asking_for_members,
        &never_answering(),
        KEEPER_ITS_LINES_AND_THEIR_CHILD,
    );
}

/// A child that a stand-in starts while its home is dropped ends with the others.
#[test]
fn ends_every_child_of_a_stand_in_that_was_starting_them_as_its_home_was_dropped() {
    const HOMES: usize = 100;
    const STARTS_CHILDREN_THAT_READ_THE_INPUT: &str = "exec 3<&0\nstarted=0\nwhile [ $started -lt 50 ]; do\ncat <&3 &\n[ $started -gt 0 ] || echo > \"$STAND_IN/forking\"\nstarted=$((started + 1))\ndone\nwait";
    const LISTS_NOTHING: &str = "true";
    for _ in 0..HOMES {
        let mut home =
            Home::empty("forking").with_keeper_doing(MEMBERS, STARTS_CHILDREN_THAT_READ_THE_INPUT);
        home.process_status_program = LISTS_NOTHING;
        let mut run = started_stand_in_of(&home, Stdio::null());
        let group = Pid::from_raw(i32::try_from(run.id()).unwrap());
        let _input_that_the_children_read = run.stdin.take();
        std::thread::spawn(move || run.wait());
        found_in_time("first child of the stand-in", || {
            home.of_the_keeper().join("forking").exists().then_some(())
        });

        drop(home);

        found_in_time("end of every process of the group", || {
            has_no_process(group).then_some(())
        });
    }
}

/// The stand-in of the home for the keys of the members, not yet started, to lead a group of its own, its input to be held by the test.
fn stand_in_of(home: &Home, output: Stdio) -> Command {
    let mut stand_in = home.command(Path::new(STAND_IN), &[MEMBERS]);
    stand_in
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(output);
    stand_in
}

/// Starts the stand-in whose group the home is to end.
fn started_stand_in_of(home: &Home, output: Stdio) -> Child {
    stand_in_of(home, output).spawn().unwrap()
}

/// Starts a stand-in of the home that leads a group of its own and is to live on until the home that outlives it goes, and waits until it is at work, echoing its input.
fn echoing_stand_in_of(home: &Home, outliving: &TestHome) -> StartedProgram {
    const SAYS_IT_IS_UP_THEN_ECHOES: &str = "echo > \"$STAND_IN/up\"\nexec cat";
    home.have_the_keeper_do(MEMBERS, SAYS_IT_IS_UP_THEN_ECHOES);
    let stand_in = StartedProgram::spawned(
        &mut stand_in_of(home, Stdio::piped()),
        "the stand-in",
        &outliving.programs,
    )
    .unwrap();
    found_in_time("stand-in at work", || {
        home.of_the_keeper().join("up").exists().then_some(())
    });
    stand_in
}

/// Requires the stand-in still to echo what it is told, and then to end well.
fn assert_still_echoes(mut stand_in: StartedProgram) {
    const STILL_HERE: &str = "still here";
    drop(writeln!(stand_in, "{STILL_HERE}"));
    close_standard_input(&mut stand_in);
    let ended = output_of_a_started_program(stand_in, COMMAND_ENDS_WITHIN).unwrap();

    assert!(ended.status.success(), "{ended:?}");
    assert_eq!(
        String::from_utf8_lossy(&ended.stdout),
        format!("{STILL_HERE}\n"),
        "{ended:?}"
    );
}

/// A stand-in that has ended and waits to be reaped leaves its group to its home.
#[test]
fn ends_the_child_of_a_stand_in_that_has_ended_and_waits_to_be_reaped() {
    const LEAVES_A_CHILD_THAT_READS_THE_INPUT: &str = "exec 3<&0\ncat <&3 &";
    let home =
        Home::empty("unreaped").with_keeper_doing(MEMBERS, LEAVES_A_CHILD_THAT_READS_THE_INPUT);
    let mut run = started_stand_in_of(&home, Stdio::piped());
    let group = Pid::from_raw(i32::try_from(run.id()).unwrap());
    let _input_that_the_child_reads = run.stdin.take();
    let mut output_that_the_child_holds = run.stdout.take().unwrap();
    wait_until_none_runs("end of the stand-in", &[run.id().to_string()]);
    std::thread::spawn(move || {
        drop(output_that_the_child_holds.read_to_end(&mut Vec::new()));
        run.wait()
    });

    drop(home);

    found_in_time("end of every process of the group", || {
        has_no_process(group).then_some(())
    });
}

/// Where nothing tells whose a group is, it is left.
#[test]
fn ends_no_group_where_the_processes_cannot_be_listed_and_fails_by_the_name_of_what_lists_them() {
    const FAILS_AND_LISTS_NOTHING: &str = "false";
    let outliving = Home::empty("outliving");
    let mut home = Home::empty("unlisted");
    home.process_status_program = FAILS_AND_LISTS_NOTHING;
    let stand_in = echoing_stand_in_of(&home, &outliving.root);

    let dropped = catch_unwind(AssertUnwindSafe(|| drop(home)));

    assert_still_echoes(stand_in);
    let failure = dropped.unwrap_err();
    let told = failure.downcast_ref::<String>().unwrap();
    assert!(told.contains(FAILS_AND_LISTS_NOTHING), "{told}");
}

/// A group whose first process is the stand-in of another home is not this home's to end.
#[test]
fn leaves_the_group_that_the_stand_in_of_another_home_leads() {
    let others = Home::empty("anothers");
    let stranger = echoing_stand_in_of(&others, &others.root);
    let home = Home::empty("reused");
    let record = home.of_the_keeper().join(STAND_IN_RUNS);
    fs::write(record.join(stranger.id().to_string()), "").unwrap();

    drop(home);

    assert_still_echoes(stranger);
}
