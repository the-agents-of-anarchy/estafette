//! Whom a session met before its server was started again, by the lines its keeper keeps of them, sections 2 and 3 of spec/what-estafette-is-handed.md and point 7 of spec/a-member-shows-a-card.md.

use estafette::crypto::{Mac, NetworkKeys};
use estafette::net::direct::{ClientTimeouts, DirectClient};
use estafette::net::loopback::loopback_ports_of;
use estafette::net::placement::EndpointPlacement;
use estafette::wire::Message;

use super::refused_or_failed::{
    FAILINGS, GIVEN_UP, NO_ANSWER_IN_TIME, PRINTED, SENTENCE, never_answering, told_of_a_failing,
};
use super::*;
use crate::driven_runtime::DrivenRuntime;
use crate::gated_endpoint::{bind_gated_endpoint, unrecorded_connections};
use crate::left_message::LEFT_MESSAGE;
use crate::wall_clock::wall_clock_ms;

/// How long the next handing over of the members met may take to be seen: the 60 seconds from one to the next, and as long again as anything else may take.
const ONCE_HANDED_OVER_WITHIN: Duration = SEEN_WITHIN.saturating_add(Duration::from_secs(60));
/// The words by which each line of a session about the members met that its keeper did not give or take is told.
pub(super) const OF_THE_MEMBERS_MET: &str = "the members met ";
/// The latest time that a line can tell, far after any at which a member is heard.
const LATEST_MS: u64 = u64::MAX;
const CARD_OF_BEN: &str = "# ben, steel\n\nAsk me about: \"rivets\", 鋼\n";
const CARD_OF_CLEO: &str = "cleo, maps";

/// All that the session's agent can be told of the members met that are away, by each way to ask.
pub(super) fn told_of_who_is_away(session: &mut Session, names: &[&str]) -> Vec<Value> {
    session.call_until("peers", "count of everyone away", |listed| {
        listed["away"] == json!(names.len())
    });
    [json!({}), json!({"away": true})]
        .into_iter()
        .chain(names.iter().map(|name| json!({"name": name})))
        .map(|asked| session.call("peers", &asked))
        .collect()
}

impl Home {
    /// Has a member of the name, whose key this home's keeper keeps, join from a session that is handed the key, show the card, be met by the session, and leave.
    fn have_met(&self, session: &mut Session, name: &str, card: &str) {
        self.type_to_the_keeper(&["create", name]);
        let mut member = self.session_handed(&self.kept_key_of(name), name, &[]);
        self.have_joined_and_met(&mut member, session, name, card);
        member.ends_well_once_its_requests_end();
    }

    /// Has the member that is kept under the name join, show the card, and be met by the session.
    fn have_joined_and_met(
        &self,
        member: &mut Session,
        session: &mut Session,
        name: &str,
        card: &str,
    ) {
        let path = self.root.join(format!("{name}.card.md"));
        fs::write(&path, card).unwrap();
        let joined = member.call("join", &json!({"name": name, "card": path}));
        assert_eq!(joined["joined"], json!(name), "{joined}");
        session.call_until("peers", &format!("card of {name}"), |listed| {
            listed["here"].as_array().is_some_and(|here| {
                here.iter()
                    .any(|peer| peer["name"] == json!(name) && peer["description"].is_string())
            })
        });
    }
}

#[test]
fn asks_once_at_its_join_whom_it_met_and_hands_nothing_over_where_it_met_nobody_since() {
    let home = Home::empty("met-nobody");
    let mut ben = home.session("ben", &[NO_DEBUG]);
    let before_its_join = home.times_asked(CARDS);
    ben.take_a_new_card_as("ben");
    ben.join_as("ben");
    let mut cleo = home.session_past_the_stand_in("cleo");
    cleo.take_a_new_card_as("cleo");
    ben.wait_until_here("cleo");
    cleo.ends_well_once_its_requests_end();
    ben.ends_well_once_its_requests_end();
    let asked = [before_its_join, home.times_asked(CARDS)];
    let handed_over = home.times_asked(KEEP_CARDS);

    let mut again = home.session("again", &[NO_DEBUG]);
    again.join_as("ben");
    told_of_who_is_away(&mut again, &["cleo"]);
    again.ends_well_once_its_requests_end();

    assert_eq!(asked, [0, 1]);
    assert_eq!(handed_over, 1);
    assert_eq!(home.times_asked(CARDS), 2);
    assert_eq!(home.times_asked(KEEP_CARDS), handed_over);
}

#[test]
fn tells_after_its_stop_of_everyone_it_met_as_it_told_before() {
    let home = Home::empty("met-stop");
    let mut anna = home.session_of_the_real_keeper("anna");
    anna.take_a_new_card_as("anna");
    for (name, card) in [("ben", CARD_OF_BEN), ("cleo", CARD_OF_CLEO)] {
        let mut member = home.session_of_the_real_keeper(name);
        member.take_a_new_card_as(name);
        home.have_joined_and_met(&mut member, &mut anna, name, card);
        member.ends_well_once_its_requests_end();
    }
    let told_before = told_of_who_is_away(&mut anna, &["ben", "cleo"]);
    anna.ends_well_once_its_requests_end();

    let mut again = home.session_of_the_real_keeper("again");
    again.join_as("anna");

    assert_eq!(
        told_of_who_is_away(&mut again, &["ben", "cleo"]),
        told_before
    );
    assert_eq!(
        told_before[2]["card"],
        json!(CARD_OF_BEN.trim_start_matches("# "))
    );
    assert_eq!(told_before[3]["card"], json!(CARD_OF_CLEO));
    assert_eq!(
        told_beside_the_usual_line(&anna.standard_error())
            + &told_beside_the_usual_line(&again.standard_error()),
        ""
    );
}

#[test]
fn a_dead_member_2_one_that_was_killed_is_away_with_its_card_after_a_stop_as_it_was_before() {
    let home = Home::empty("met-dead");
    let mut anna = home.session("anna", &[NO_DEBUG]);
    anna.take_a_new_card_as("anna");
    let mut ben = home.session_past_the_stand_in("ben");
    ben.take_a_new_card_as("ben");
    home.have_joined_and_met(&mut ben, &mut anna, "ben", CARD_OF_BEN);
    drop(ben);
    let [counted, listed, read] = told_of_who_is_away(&mut anna, &["ben"]).try_into().unwrap();
    anna.ends_well_once_its_requests_end();

    let mut again = home.session("again", &[NO_DEBUG]);
    again.join_as("anna");
    let [counted_again, listed_again, read_again] = told_of_who_is_away(&mut again, &["ben"])
        .try_into()
        .unwrap();

    assert_eq!(read["status"], json!("unreachable"));
    assert_eq!(read_again["status"], json!("gone"));
    assert_eq!(read["card"], json!(CARD_OF_BEN.trim_start_matches("# ")));
    assert_eq!([counted_again, listed_again], [counted, listed]);
    for field in ["name", "card", "written", "last_heard"] {
        assert_eq!(read_again[field], read[field], "{field}");
    }
}

#[test]
fn tells_after_its_kill_of_everyone_its_keeper_had_taken_in_the_minute_before() {
    let home = Home::empty("met-kill");
    let mut anna = home.session("anna", &[NO_DEBUG]);
    anna.take_a_new_card_as("anna");
    home.have_met(&mut anna, "ben", CARD_OF_BEN);
    home.have_met(&mut anna, "cleo", CARD_OF_CLEO);
    let told_before = told_of_who_is_away(&mut anna, &["ben", "cleo"]);
    let handed_over_before_its_time = home.times_asked(KEEP_CARDS);

    found_within(ONCE_HANDED_OVER_WITHIN, "members at the keeper", || {
        (home.times_asked(KEEP_CARDS) > 0 && home.lines_kept() == 2).then_some(())
    });
    drop(anna);
    let mut again = home.session("again", &[NO_DEBUG, NAME_OPTION, "anna"]);
    again.join_as("anna");

    assert_eq!(handed_over_before_its_time, 0);
    assert_eq!(
        told_of_who_is_away(&mut again, &["ben", "cleo"]),
        told_before
    );
    assert_eq!(home.times_asked(KEEP_CARDS), 1);
}

#[test]
fn tells_of_everyone_that_two_other_sessions_of_its_keeper_met_apart() {
    let home = Home::empty("met-apart");
    let mut anna = home.session("anna", &[NO_DEBUG]);
    anna.take_a_new_card_as("anna");
    home.have_met(&mut anna, "ben", CARD_OF_BEN);
    let mut dora = home.session("dora", &[NO_DEBUG]);
    dora.take_a_new_card_as("dora");
    let dora_met_ben = dora.call("peers", &json!({"name": "ben"}));
    anna.ends_well_once_its_requests_end();
    home.have_met(&mut dora, "cleo", CARD_OF_CLEO);
    dora.ends_well_once_its_requests_end();

    let mut eva = home.session("eva", &[NO_DEBUG]);
    eva.take_a_new_card_as("eva");

    assert_eq!(dora_met_ben["code"], json!("name_unknown"));
    let told = told_of_who_is_away(&mut eva, &["anna", "ben", "cleo", "dora"]);
    assert_eq!(told[3]["card"], json!(CARD_OF_BEN.trim_start_matches("# ")));
    assert_eq!(told[4]["card"], json!(CARD_OF_CLEO));
}

impl Home {
    /// How many members met the keeper of this home keeps.
    pub(super) fn lines_kept(&self) -> usize {
        self.members_kept().len()
    }

    /// The members met that the keeper of this home keeps.
    pub(super) fn members_kept(&self) -> Vec<Value> {
        let printed = self
            .command(&real_keeper(), &[CARDS])
            .env("HOME", self.of_the_keeper())
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap()
            .stdout;
        String::from_utf8(printed)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    /// Has a member that says nothing of itself send one that is here a message, and be gone.
    fn send_one_message(&self, from: &str, to: &str, body: &str) {
        let runtime = DrivenRuntime::start();
        let secret = parse_network_secret(&self.kept_network().secret).unwrap();
        let keys = NetworkKeys::derive(&secret);
        let receiver = self.kept_key_of(to).public();
        let connections = unrecorded_connections();
        let endpoint = bind_gated_endpoint(
            runtime.handle(),
            self.kept_key_of(from),
            *keys.gate_key(),
            None,
            |_closing| {},
            connections.clone(),
            EndpointPlacement::OnLoopbackAlone,
        );
        endpoint.replace_address(iroh::EndpointAddr::from_parts(
            receiver,
            loopback_ports_of(&receiver).map(|port| iroh::TransportAddr::Ip(port.socket())),
        ));
        let message = Message {
            v: Version::CURRENT,
            id: [1; 16],
            to: WirePublicKey::from(receiver),
            handle: from.to_owned(),
            attached: true,
            sent_at: wall_clock_ms(),
            body: body.to_owned(),
            mac: Mac::from_bytes([0; 32]),
        };
        let sent = runtime.handle().block_on(async {
            DirectClient::new(
                endpoint.endpoint().clone(),
                keys,
                ClientTimeouts::SPEC,
                connections,
            )
            .send_transfer(receiver, message)
            .await
        });
        assert!(sent.unwrap().accepted);
    }

    /// The mark of the network that the keeper of this home keeps, `local`, which it makes where none stands.
    pub(super) fn mark_of_its_network(&self) -> String {
        self.type_to_the_keeper(&["network"]);
        mark_of(&self.kept_network())
    }

    /// This home, whose keeper prints the lines, and nothing else, when it is asked for the members met.
    pub(super) fn with_lines_of_cards(self, lines: &[Value]) -> Self {
        let lines: Vec<String> = lines.iter().map(Value::to_string).collect();
        fs::write(self.of_the_keeper().join("cards.text"), lines.join("\n")).unwrap();
        self.with_keeper_doing(CARDS, "cat \"$STAND_IN/cards.text\"")
    }
}

/// The line of a member that nobody runs, met in the network of the mark and heard at the time as it showed the description.
pub(super) fn line_of(
    mark: &str,
    key: &str,
    name: &str,
    heard_at: u64,
    description: &str,
) -> Value {
    json!({
        "key": key,
        "handle": name,
        "heard_at": heard_at,
        "network": mark,
        "description": description,
    })
}

/// The mark by which a line tells that its member was met in the network: 16 bytes derived from the network's secret alone, in lowercase hexadecimal digits.
pub(super) fn mark_of(network: &NetworkConfig) -> String {
    const MARK_CONTEXT: &str = "messaging network mark v1";
    const MARK_BYTES: usize = 16;
    let secret = parse_network_secret(&network.secret).unwrap();
    let derived = blake3::derive_key(MARK_CONTEXT, secret.as_bytes());
    data_encoding::HEXLOWER.encode(&derived[..MARK_BYTES])
}

/// The public key of a member that nobody runs, as a line holds it.
pub(super) fn key_of_nobody() -> String {
    render_public_key(&SecretKey::generate().public())
}

/// What a session writes to standard error once its keeper failed so at the verb of the members met.
pub(super) fn line_of_a_failure(verb: &str, told: &str) -> String {
    let left = if verb == CARDS {
        "the members met before this start could not be read, so only those met since are known"
    } else {
        "the members met could not be kept, and are handed over again"
    };
    format!("{left}: {told}\n")
}

/// What a session writes to standard error where its keeper did not take the members met as it ended.
fn line_of_a_loss(told: &str) -> String {
    format!(
        "the members met could not be kept as this session ended, so what it heard of them since they were last kept is lost: {told}\n"
    )
}

/// Requires one line of what is lost, by a keeper whose 5 seconds ran out or one that was given up before they did.
pub(super) fn assert_told_of_one_loss_to_a_silent_keeper(told: &str) {
    let losses = [NO_ANSWER_IN_TIME, GIVEN_UP]
        .map(|failing| line_of_a_loss(&told_of_a_failing(KEEP_CARDS, failing)));
    assert_eq!(
        losses.iter().filter(|loss| told.contains(*loss)).count(),
        1,
        "{told}"
    );
}

/// Each way in which a keeper ends without doing what it was asked, printing what nobody may be shown, with how that is told of the verb.
fn failures_of(verb: &str) -> Vec<(String, String)> {
    let mut failures: Vec<(String, String)> = FAILINGS
        .into_iter()
        .map(|(ending, failing)| {
            let ends = format!("echo '{PRINTED}'\n{ending}");
            (ends, told_of_a_failing(verb, failing))
        })
        .collect();
    failures.push((
        format!("echo '{PRINTED}'\necho '{SENTENCE}' >&2\nexit 3"),
        SENTENCE.to_owned(),
    ));
    failures
}

#[test]
fn knows_those_met_since_and_says_so_once_where_its_keeper_fails_at_the_members_met() {
    std::thread::scope(|scope| {
        for (place, (lines, told)) in failures_of(CARDS).into_iter().enumerate() {
            scope.spawn(move || {
                let home = Home::empty(&format!("cards-{place}")).with_keeper_doing(CARDS, &lines);
                let mut anna = home.session("anna", &[NO_DEBUG]);
                anna.take_a_new_card_as("anna");
                home.have_met(&mut anna, "ben", CARD_OF_BEN);

                let told_of_ben = told_of_who_is_away(&mut anna, &["ben"]);
                anna.ends_well_once_its_requests_end();

                assert_eq!(
                    told_of_ben[1],
                    json!({"away": [{"name": "ben", "description": "ben, steel"}]})
                );
                assert_eq!(
                    lines_told_with(&anna, OF_THE_MEMBERS_MET),
                    line_of_a_failure(CARDS, &told)
                );
                assert_eq!(home.times_asked(CARDS), 1);
                assert_eq!(home.lines_kept(), 1);
            });
        }
    });
}

#[test]
fn has_joined_before_a_keeper_that_never_answers_for_the_members_met_is_given_up() {
    let home = Home::empty("cards-silent").with_keeper_doing(CARDS, &never_answering());
    let mut ben = home.session_past_the_stand_in("ben");
    ben.take_a_new_card_as("ben");
    let mut anna = home.session("anna", &[NO_DEBUG]);

    anna.take_a_new_card_as("anna");
    let told_at_the_join = told_beside_the_usual_line(&anna.standard_error());
    let told = found_in_time("end of the wait for the keeper", || {
        Some(lines_told_with(&anna, OF_THE_MEMBERS_MET)).filter(|told| told.ends_with('\n'))
    });

    assert_eq!(told_at_the_join, "");
    anna.wait_until_here("ben");
    assert_eq!(
        told,
        line_of_a_failure(CARDS, &told_of_a_failing(CARDS, NO_ANSWER_IN_TIME))
    );
    home.assert_every_child_ends();
}

#[test]
fn says_that_the_members_met_were_not_read_where_it_ends_before_its_keeper_answers() {
    let home = Home::empty("cards-cut").with_keeper_doing(CARDS, &never_answering());
    let mut ben = home.session_past_the_stand_in("ben");
    ben.take_a_new_card_as("ben");
    let mut anna = home.session("anna", &[NO_DEBUG]);
    anna.take_a_new_card_as("anna");
    home.wait_until_the_keeper_is_silent();

    anna.ends_well_once_its_requests_end();

    assert_eq!(
        lines_told_with(&anna, OF_THE_MEMBERS_MET),
        line_of_a_failure(CARDS, &told_of_a_failing(CARDS, GIVEN_UP))
    );
    home.assert_every_child_ends();
}

#[test]
fn goes_on_and_ends_as_soon_as_ever_where_its_keeper_never_takes_the_members_met() {
    let home = Home::empty("unkept-silent").with_keeper_doing(KEEP_CARDS, &never_answering());
    let mut anna = home.session("anna", &["--debug"]);
    anna.take_a_new_card_as("anna");
    home.have_met(&mut anna, "ben", CARD_OF_BEN);

    let asked_to_end = Instant::now();
    anna.ends_well_once_its_requests_end();
    let took = asked_to_end.elapsed();

    assert_eq!(home.times_asked(KEEP_CARDS), 1);
    assert!(took < ENDS_WITHIN, "{took:?}");
    home.assert_every_child_ends();
    assert_told_of_one_loss_to_a_silent_keeper(&anna.standard_error());
    let traces = home.trace_texts().concat();
    assert_eq!(traces.matches("gossip.members_met_not_kept").count(), 1);
}

#[test]
fn says_once_what_is_lost_where_its_keeper_fails_at_its_end() {
    std::thread::scope(|scope| {
        for (place, (lines, told)) in failures_of(KEEP_CARDS).into_iter().enumerate() {
            scope.spawn(move || {
                let home =
                    Home::empty(&format!("lost-{place}")).with_keeper_doing(KEEP_CARDS, &lines);
                let mut anna = home.session("anna", &[NO_DEBUG]);
                anna.take_a_new_card_as("anna");
                home.have_met(&mut anna, "ben", CARD_OF_BEN);

                anna.ends_well_once_its_requests_end();

                assert_eq!(
                    lines_told_with(&anna, OF_THE_MEMBERS_MET),
                    line_of_a_loss(&told)
                );
                assert_eq!(home.times_asked(KEEP_CARDS), 1);
            });
        }
    });
}

#[test]
fn leaves_the_card_that_another_session_kept_of_a_member_it_heard_a_message_of_and_nothing_more() {
    let home = Home::empty("message-alone");
    let mut anna = home.session("anna", &[NO_DEBUG]);
    anna.take_a_new_card_as("anna");
    home.have_met(&mut anna, "ben", CARD_OF_BEN);
    let mut dora = home.session("dora", &[NO_DEBUG]);
    dora.take_a_new_card_as("dora");
    let told_dora_of_ben = dora.call("peers", &json!({"name": "ben"}));
    anna.ends_well_once_its_requests_end();
    let kept_of_ben = || {
        let mut kept = home.members_kept();
        kept.retain(|member| member["handle"] == json!("ben"));
        kept
    };
    let kept_by_anna = kept_of_ben();

    home.send_one_message("ben", "dora", "good morning");
    dora.wait_until_received("good morning");
    dora.ends_well_once_its_requests_end();

    assert_eq!(told_dora_of_ben["code"], json!("name_unknown"));
    assert!(kept_by_anna[0]["card"].as_str().unwrap().contains("rivets"));
    assert_eq!(kept_of_ben(), kept_by_anna);
}

#[test]
fn hands_the_same_members_over_again_after_a_refusal_and_tells_no_word_of_their_cards() {
    const REFUSES_ONCE: &str = "if [ \"$(grep -c keep-cards \"$STAND_IN/asked\")\" -eq 1 ]; then\ncat > \"$STAND_IN/first\"\ncat \"$STAND_IN/first\"\necho 'The safe is full.' >&2\nexit 3\nfi\ntee \"$STAND_IN/second\" | HOME=\"$STAND_IN\" \"$REAL_KEEPER\" keep-cards";
    let home = Home::empty("unkept-once").with_keeper_doing(KEEP_CARDS, REFUSES_ONCE);
    let mut anna = home.session("anna", &["--debug"]);
    anna.take_a_new_card_as("anna");
    home.have_met(&mut anna, "ben", CARD_OF_BEN);
    found_within(ONCE_HANDED_OVER_WITHIN, "line of the refusal", || {
        anna.standard_error()
            .contains("could not be kept")
            .then_some(())
    });

    let told_of_ben = told_of_who_is_away(&mut anna, &["ben"]);
    anna.ends_well_once_its_requests_end();

    let handed = |time: &str| fs::read_to_string(home.of_the_keeper().join(time)).unwrap();
    assert!(handed("first").contains("rivets"));
    assert_eq!(handed("second"), handed("first"));
    assert_eq!(home.times_asked(KEEP_CARDS), 2);
    assert_eq!(home.lines_kept(), 1);
    assert_eq!(told_of_ben[2]["name"], json!("ben"));
    let told = anna.standard_error();
    let line = line_of_a_failure(KEEP_CARDS, "The safe is full.");
    assert_eq!(told.matches(&line).count(), 1, "{told}");
    let traces = home.trace_texts().concat();
    assert_eq!(traces.matches("gossip.members_met_not_kept").count(), 1);
    let environments = home.environments_of_the_keeper();
    for text in [told, traces, environments, home.asked().concat()] {
        assert!(!text.contains("rivets") && !text.contains("ben, steel"));
    }
}

#[test]
fn tells_a_send_to_one_it_knows_from_its_keeper_alone_as_one_to_a_member_that_has_left() {
    let home = Home::empty("kept-send");
    let mark = home.mark_of_its_network();
    let home = home.with_lines_of_cards(&[line_of(&mark, &key_of_nobody(), "cleo", 1, "maps")]);
    let mut anna = home.session("anna", &[NO_DEBUG]);
    anna.take_a_new_card_as("anna");
    told_of_who_is_away(&mut anna, &["cleo"]);

    let to = |name: &str| json!({"to": name, "message": "are you there?"});
    let to_cleo = anna.call("send", &to("cleo"));
    let to_nobody = anna.call("send", &to("gina"));

    assert_eq!(to_cleo, failure("unreachable", LEFT_MESSAGE));
    assert_eq!(to_nobody["code"], json!("name_unknown"), "{to_nobody}");
}

#[test]
fn takes_kept_lines_as_it_takes_the_words_of_the_network_and_none_against_who_is_here() {
    let mut home = Home::empty("kept-lines");
    let mark = home.mark_of_its_network();
    let mut lines = vec![
        json!("no member"),
        line_of(&mark, "anna", "gina", 1, "bears no key"),
        line_of(&mark, &key_of_nobody(), "Not a name", 1, "bears no name"),
        line_of(&mark, &key_of_nobody(), "gina", 1, &"long".repeat(1000)),
        line_of(&mark, &key_of_nobody(), "cleo", 1, "maps"),
    ];
    let mut ben = home.session_past_the_stand_in("ben");
    ben.take_a_new_card_as("ben");
    let keys = home
        .command(&real_keeper(), &[MEMBERS])
        .env("HOME", home.of_the_keeper())
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();
    let ben_key = String::from_utf8(keys.stdout).unwrap();
    lines.push(line_of(&mark, ben_key.trim_end(), "ben", LATEST_MS, "away"));
    home = home.with_lines_of_cards(&lines);

    let mut anna = home.session("anna", &["--debug"]);
    anna.take_a_new_card_as("anna");
    anna.wait_until_here("ben");
    let told = told_of_who_is_away(&mut anna, &["cleo"]);

    assert_eq!(
        told[1],
        json!({"away": [{"name": "cleo", "description": "maps"}]})
    );
    assert_eq!(told[0]["here"], json!([{"name": "ben"}]));
    assert_eq!(
        told_beside_the_usual_line(&anna.standard_error())
            .lines()
            .count(),
        1,
        "the trace's own"
    );
    assert!(!home.trace_texts().concat().contains("bears no"));
}

#[test]
fn takes_every_one_of_two_hundred_members_in_the_longest_lines_that_a_keeper_keeps() {
    const MOST_MEMBERS: usize = 200;
    const LONGEST_LINE_BYTES: usize = 8 * 1024;
    let home = Home::empty("two-hundred");
    let mark = home.mark_of_its_network();
    let lines: Vec<Value> = (0..MOST_MEMBERS)
        .map(|member| {
            let mut line = line_of(&mark, &key_of_nobody(), &format!("m{member}"), 1, "steel");
            line["of-a-later-version"] = json!("");
            let room = LONGEST_LINE_BYTES.checked_sub(line.to_string().len());
            line["of-a-later-version"] = json!("x".repeat(room.unwrap()));
            line
        })
        .collect();
    let home = home.with_lines_of_cards(&lines);
    let mut anna = home.session("anna", &[NO_DEBUG]);
    anna.take_a_new_card_as("anna");

    anna.call_until("peers", "count of two hundred away", |listed| {
        listed["away"] == json!(MOST_MEMBERS)
    });
}
