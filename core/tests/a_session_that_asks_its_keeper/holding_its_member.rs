//! The run of the keeper that holds a session's member, from its join until it leaves.

use std::io::Write;
use std::net::UdpSocket;

use super::*;
use crate::judged_once_at_the_start::JUDGED_ONCE_AT_THE_START;
use crate::runtime_directory_without_locks::{
    runtime_directory_without_locks_in, told_of_no_lock_at,
};

const KEEPER_ENDED: &str = "process.keeper_ended";
/// What the trace's line of a session that has let its key go holds.
const LET_GO: [&str; 2] = ["process.lock_released", ""];
/// What a keeper does that prints a key and holds it until the test writes to the fifo, or its standard input closes.
const HOLDS_UNTIL_TOLD: &str = "cat \"$STAND_IN/key.text\"\nread -r told < \"$STAND_IN/told\"\necho \"at the end\" >&2\nexit 5";

/// What a keeper does that gives the key written beside it to one run at a time, refusing it to every other, before it waits for what the lines after it wait for.
const GIVES_THE_KEY_TO_ONE: &str = "if [ -f \"$STAND_IN/holder\" ] && kill -0 \"$(cat \"$STAND_IN/holder\")\" 2> /dev/null; then\necho 'held' >&2\nexit 4\nfi\necho $$ > \"$STAND_IN/holder\"\ncat \"$STAND_IN/key.text\"";
/// How long a keeper has to end once its session has let its key go.
const ENDS_ONCE_LET_GO_WITHIN: Duration = Duration::from_secs(5);

/// A home whose keeper gives a key to one run at a time and overlooks that its input closes.
fn overlooking_the_close(tag: &str) -> Home {
    Home::empty(tag)
        .with_keeper_doing(
            "key",
            &format!("{GIVES_THE_KEY_TO_ONE}\nmkfifo \"$STAND_IN/silence\"\nexec cat <> \"$STAND_IN/silence\" > /dev/null"),
        )
        .with_key(&SecretKey::generate())
}

/// A home whose keeper has made anna and gives her key to whoever asks, so that the lock of the runtime directory alone keeps a second session from it, and that key.
fn home_whose_keeper_gives_annas_key_to_all(tag: &str) -> (Home, SecretKey) {
    let home = Home::empty(tag);
    home.type_to_the_keeper(&["create", "anna"]);
    let key = home.kept_key_of("anna");
    let home = home
        .with_key(&key)
        .with_keeper_doing("key", GIVES_THE_KEY_WRITTEN_THERE);
    (home, key)
}

impl Home {
    /// A session handed the key, which asks a keeper for its network and for no key: the real one, which keeps whom the session meets in a data directory apart from this home's.
    pub(super) fn session_handed(
        &self,
        key: &SecretKey,
        label: &str,
        arguments: &[&str],
    ) -> Session {
        let mut command = self.server_past_the_stand_in();
        command
            .args(arguments)
            .env("XDG_DATA_HOME", self.root.join("data-apart"))
            .env(KEY_VARIABLE, handed_text_of(key));
        self.started(label, command)
    }
}

#[test]
fn leaves_its_name_free_as_it_ends_though_its_keeper_overlooks_the_close() {
    let home = overlooking_the_close("overlooked");
    let mut anna = home.session("anna", &[NO_DEBUG]);
    anna.join_as("anna");

    let asked_to_end = Instant::now();
    anna.ends_well_once_its_requests_end();
    let took = asked_to_end.elapsed();
    let mut next = home.session("next", &[NO_DEBUG]);
    next.join_as("anna");
    next.ends_well_once_its_requests_end();

    assert!(took < ENDS_WITHIN, "{took:?}");
}

#[test]
fn is_the_one_session_of_its_key_on_the_machine_beside_one_handed_the_key_and_one_of_another_keeper()
 {
    let (home, key) = home_whose_keeper_gives_annas_key_to_all("one-of-a-key");
    let ways: [&dyn Fn(&str) -> Session; 2] =
        [&|label| home.session_handed(&key, label, &[]), &|label| {
            home.session_past_the_stand_in(label)
        }];

    for start_another in ways {
        let mut kept = home.session("kept", &[NO_DEBUG]);
        kept.join_as("anna");
        let mut another = start_another("another");
        let beside_the_kept = another.call("join", &json!({"name": "anna"}));
        assert_eq!(
            beside_the_kept["code"],
            json!("name_in_use"),
            "{beside_the_kept}"
        );
        assert_eq!(kept.call("peers", &json!({}))["you"], json!("anna"));

        kept.ends_well_once_its_requests_end();
        another.join_as("anna");
        let mut kept = home.session("kept-later", &[NO_DEBUG]);
        let beside_another = kept.call("join", &json!({"name": "anna"}));
        assert_eq!(
            beside_another["code"],
            json!("name_in_use"),
            "{beside_another}"
        );
        assert_eq!(another.call("peers", &json!({}))["you"], json!("anna"));
    }
}

#[test]
fn a_key_is_handed_in_point_1a_departs_no_longer_than_until_another_session_here_goes_on_as_its_member()
 {
    const SPEC_DEPARTURE_WAIT_MS: u64 = 5000;
    let (home, key) = home_whose_keeper_gives_annas_key_to_all("claimed-again");
    let mut kept = home.session("kept", &["--debug"]);
    kept.join_as("anna");
    let mut next = home.session_handed(&key, "next", &[NAME_OPTION, "anna"]);

    kept.ends_well_once_its_requests_end();

    let traced = home.trace_texts().concat();
    let over: Value = serde_json::from_str(
        traced
            .lines()
            .find(|line| line.contains("process.departure_wait_over"))
            .unwrap(),
    )
    .unwrap();
    assert!(
        over["wait_ms"].as_u64().unwrap() < SPEC_DEPARTURE_WAIT_MS,
        "{over}"
    );
    assert_eq!(next.call("peers", &json!({}))["you"], json!("anna"));
}

#[test]
fn a_key_is_handed_in_point_1a_asks_again_at_its_start_while_a_session_handed_the_key_lives_by_it()
{
    let (home, key) = home_whose_keeper_gives_annas_key_to_all("asks-again");
    let mut earlier = home.session_handed(&key, "earlier", &[]);
    earlier.join_as("anna");
    let mut kept = home.session("kept", &[NO_DEBUG, NAME_OPTION, "anna"]);

    found_in_time("second question for the key", || {
        (home.times_asked("key anna") >= 2).then_some(())
    });
    earlier.ends_well_once_its_requests_end();

    assert_eq!(kept.call("peers", &json!({}))["you"], json!("anna"));
}

#[test]
fn a_key_is_handed_in_point_1a_does_not_join_in_a_runtime_directory_where_no_lock_can_be_made() {
    let home = Home::empty("no-locks");
    let trial = runtime_directory_without_locks_in(&home.root);

    let mut anna = home.session("anna", &[NO_DEBUG]);

    let told = anna.call("join", &json!({"name": "anna", "new": true}));

    assert_eq!(
        told,
        failure(
            "unreachable",
            &format!(
                "This session did not join: {}. {JUDGED_ONCE_AT_THE_START}",
                told_of_no_lock_at(&trial)
            )
        )
    );
    assert_eq!(home.asked(), Vec::<String>::new());
}

#[test]
fn leaves_the_name_of_a_join_that_did_not_come_about_free_though_its_keeper_overlooks_the_close() {
    let (_home, mut anna, _taken) =
        session_whose_port_is_taken(overlooking_the_close("overlooked-join"));
    let refused = anna.call("join", &json!({"name": "anna"}));
    let let_go = Instant::now();

    let mut told = anna.call("join", &json!({"name": "anna"}));
    while told["code"] == json!("name_in_use") {
        assert!(let_go.elapsed() < SEEN_WITHIN, "{told}");
        told = anna.call("join", &json!({"name": "anna"}));
    }
    let free_after = let_go.elapsed();
    anna.ends_well_once_its_requests_end();

    assert_eq!(refused["code"], json!("unreachable"), "{refused}");
    assert_eq!(told, refused);
    assert!(free_after < ENDS_ONCE_LET_GO_WITHIN * 2, "{free_after:?}");
}

#[test]
fn lets_its_keeper_end_by_itself_while_it_departs() {
    let home = Home::empty("tidies")
        .with_keeper_doing(
            "key",
            "cat \"$STAND_IN/key.text\"\ncat > /dev/null\nread -r told < \"$STAND_IN/told\"\necho > \"$STAND_IN/tidied\"",
        )
        .with_key(&SecretKey::generate());
    let mut told = home.pipe_to_the_keeper("told");
    let mut anna = home.session("anna", &["--debug"]);
    anna.join_as("anna");

    close_standard_input(&mut anna.child);
    home.wait_until_traced("key let go", LET_GO);
    let looked = home.typed_to_the_keeper(&[MEMBERS]);
    told.write_all(b"tidy\n").unwrap();

    assert!(looked.status.success(), "{looked:?}");

    found_in_time("last act of the keeper", || {
        home.of_the_keeper().join("tidied").exists().then_some(())
    });
}

#[test]
fn leaves_its_name_free_within_a_second_of_its_kill() {
    let home = Home::empty("killed");
    let mut anna = home.session("anna", &[NO_DEBUG]);
    anna.take_a_new_card_as("anna");

    home.assert_free_within_a_second_of("anna", || {
        anna.child.kill();
    });
}

#[test]
fn leaves_its_name_free_within_a_second_of_its_close_though_it_waits_longer_to_depart() {
    let home = Home::empty("left");
    let mut anna = home.session("anna", &[NO_DEBUG]);
    anna.take_a_new_card_as("anna");

    home.assert_free_within_a_second_of("anna", || {
        close_standard_input(&mut anna.child);
    });

    assert!(anna.child.try_wait().unwrap().is_none(), "it had ended");
}

/// The home, in whose network a host is named, with a session there whose UDP port another process holds as long as the value lives, and that port.
fn session_whose_port_is_taken(home: Home) -> (Home, Session, UdpSocket) {
    let taken = UdpSocket::bind("0.0.0.0:0").unwrap();
    let port = taken.local_addr().unwrap().port().to_string();
    home.type_to_the_keeper(&["network", "create", LOCAL_NETWORK]);
    let mut network = crate::network_in_file::network_in_file(
        &home
            .of_the_keeper()
            .join(NETWORKS_FROM_HOME)
            .join("local.toml"),
    );
    network.hosts.push(host_nobody_runs());
    let home = home.with_network(&network);
    let anna = home.session("anna", &[NO_DEBUG, "--udp-port", &port]);
    (home, anna, taken)
}

#[test]
fn leaves_its_name_free_within_a_second_of_a_join_that_did_not_come_about() {
    let (home, mut anna, taken) = session_whose_port_is_taken(Home::empty("unjoined"));
    let port = taken.local_addr().unwrap().port();

    let refused = anna.call("join", &json!({"name": "anna", "new": true}));

    assert_eq!(refused["code"], json!("unreachable"), "{refused}");
    assert!(
        refused["message"].as_str().unwrap().starts_with(&format!(
            "This session did not join its network: another process holds UDP port {port}."
        )),
        "{refused}"
    );
    home.assert_soon_free("anna");
    assert!(anna.child.try_wait().unwrap().is_none(), "it had ended");
}

/// A host that no process runs.
fn host_nobody_runs() -> estafette::config::Host {
    estafette::config::Host {
        id: estafette::wire::WirePublicKey::from(SecretKey::generate().public()),
        relay: RELAY_NOBODY_RUNS.to_owned(),
        ts: None,
        origin: estafette::config::HostOrigin::Configured,
    }
}

#[test]
fn stays_the_member_it_is_when_its_keeper_ends_and_tells_of_that_once_with_the_verb_and_the_status()
{
    let home = Home::empty("outlived")
        .with_keeper_doing("key", HOLDS_UNTIL_TOLD)
        .with_key(&SecretKey::generate());
    let mut told = home.pipe_to_the_keeper("told");
    let mut anna = home.session("anna", &[]);
    anna.join_as("anna");
    let before = home.trace_texts().concat();

    told.write_all(b"end\n").unwrap();
    let recorded = found_in_time("event of the keeper's end", || {
        let traces = home.trace_texts().concat();
        traces.contains(KEEPER_ENDED).then_some(traces)
    });

    assert!(!before.contains(KEEPER_ENDED));
    assert_eq!(anna.call("peers", &json!({}))["you"], json!("anna"));
    let events: Vec<Value> = recorded
        .lines()
        .filter(|line| line.contains(KEEPER_ENDED))
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(events.len(), 1, "{events:?}");
    let told = events[0].to_string();
    assert!(
        told.contains(r#""verb":"key""#) && told.contains(r#""status":5"#),
        "{told}"
    );
    let line = "the program that holds this session's key by `key` is gone: it ended with status 5. The session goes on, and nothing keeps another one from its name";
    assert_eq!(anna.standard_error().matches(line).count(), 1);
    assert!(!anna.standard_error().contains("at the end"));
}

#[test]
fn says_nothing_of_a_keeper_that_ends_because_its_session_does() {
    let home = Home::empty("quiet");
    let mut anna = home.session("anna", &[]);
    anna.take_a_new_card_as("anna");

    anna.ends_well_once_its_requests_end();

    let traces = home.trace_texts().concat();
    assert!(
        traces.contains("process.lock_released"),
        "no trace of the stop"
    );
    assert!(!traces.contains(KEEPER_ENDED));
}
