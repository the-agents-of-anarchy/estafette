use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::time::Duration;

use iroh::SecretKey;
use serde_json::{Value, json};

use crate::events_lines::{
    ACKNOWLEDGED_OUTCOME, INTRODUCE_KIND, KIND_FIELD, MESSAGE_FIELD, MESSAGE_KIND, OUTCOME_FIELD,
    PAYLOAD_ACCEPTED_EVENT, PAYLOAD_DROPPED_EVENT, PEER_FIELD, PRESENCE_PAYLOAD_KIND,
    REQUEST_SENT_EVENT, SEQ_FIELD, is_accepted_payload_of, is_acknowledged_request_of_kind,
    is_dropped_payload_of, is_dropped_payload_of_seq, short_id_text,
};
use crate::member_events::{COUNTERS_EVENT, MemberEvents};
use crate::new_presence_window::{assert_acknowledged_promptly_after, new_presence_accepted};
use crate::node_start::{MOMENT_FIELD, NODE_START_MOMENT, is_counters_snapshot_of_moment};
use crate::remove_scratch::remove_scratch;
use crate::spec_bounds::SPEC_DELIVERED_WITHIN_OF_NEW_PRESENCE;
use crate::this_process_directory::fresh_directory_of_this_process_in;
use crate::time_passing::{is_counters_snapshot_at_or_after, wall_after};
use estafette_trace_reader::line_fixtures::MEMBER_RUN;
use estafette_trace_reader::{TraceLine, WallMs, WritingProcess, parse_trace_lines};

/// How many seeded cases each judge's fixture draws.
const CASES: u64 = 6;
/// The kind of payload a Departure is, as an events line names it.
const DEPARTURE_KIND: &str = "departure";
/// A moment a counters snapshot names that no node records at its start.
const REBIND_MOMENT: &str = "rebound";
/// An outcome of a request its recipient did not acknowledge.
const FAILED_OUTCOME: &str = "failed";
/// The number every built line carries in its run.
const BUILT_LINE_NUMBER: u64 = 0;

/// The text of one events line as a member writes it: the header, the event's name and its own fields in order.
fn line_text(mono_ms: u64, wall_ms: u64, event: &str, fields: &[(&str, Value)]) -> String {
    let own_fields = fields
        .iter()
        .map(|(key, value)| format!(",{}:{value}", json!(key)));
    format!(
        "{{\"v\":{},\"run\":\"{MEMBER_RUN}\",\"n\":{BUILT_LINE_NUMBER},\"mono_ms\":{mono_ms},\"wall_ms\":{wall_ms},\"event\":{}{}}}\n",
        estafette::trace::FORMAT_VERSION,
        json!(event),
        own_fields.collect::<String>()
    )
}

/// The events line as a member writes it, read back by the trace reader.
fn built_line(event: &str, fields: &[(&str, Value)]) -> TraceLine {
    parse_trace_lines(
        line_text(0, 0, event, fields).as_bytes(),
        WritingProcess::Ended,
    )
    .unwrap()
    .remove(0)
}

/// The fields of a payload's events line: its kind, its signer's short id and its seq.
fn payload_fields(kind: &str, peer: &str, seq: u64) -> [(&'static str, Value); 3] {
    [
        (KIND_FIELD, json!(kind)),
        (PEER_FIELD, json!(peer)),
        (SEQ_FIELD, json!(seq)),
    ]
}

#[test]
fn observability_decision_6_a_dropped_payload_is_judged_by_its_event_kind_and_signer_alone() {
    for case in 0..CASES {
        let peer = format!("{case:010x}");
        let other_peer = format!("{:010x}", case + 1);
        let seq = 100 + case;
        let dropped =
            |kind, peer: &str| built_line(PAYLOAD_DROPPED_EVENT, &payload_fields(kind, peer, seq));

        assert!(is_dropped_payload_of(
            &dropped(PRESENCE_PAYLOAD_KIND, &peer),
            PRESENCE_PAYLOAD_KIND,
            &peer
        ));
        assert!(!is_dropped_payload_of(
            &dropped(DEPARTURE_KIND, &peer),
            PRESENCE_PAYLOAD_KIND,
            &peer
        ));
        assert!(!is_dropped_payload_of(
            &dropped(PRESENCE_PAYLOAD_KIND, &other_peer),
            PRESENCE_PAYLOAD_KIND,
            &peer
        ));
        let accepted = built_line(
            PAYLOAD_ACCEPTED_EVENT,
            &payload_fields(PRESENCE_PAYLOAD_KIND, &peer, seq),
        );
        assert!(!is_dropped_payload_of(
            &accepted,
            PRESENCE_PAYLOAD_KIND,
            &peer
        ));
    }
}

#[test]
fn observability_decision_6_a_dropped_payload_of_a_seq_is_that_one_payload_and_no_other_its_signer_sent()
 {
    for case in 0..CASES {
        let peer = format!("{case:010x}");
        let seq = 100 + case;
        let dropped = |seq| {
            built_line(
                PAYLOAD_DROPPED_EVENT,
                &payload_fields(PRESENCE_PAYLOAD_KIND, &peer, seq),
            )
        };

        assert!(is_dropped_payload_of_seq(
            &dropped(seq),
            PRESENCE_PAYLOAD_KIND,
            &peer,
            seq
        ));
        assert!(!is_dropped_payload_of_seq(
            &dropped(seq + 1),
            PRESENCE_PAYLOAD_KIND,
            &peer,
            seq
        ));
        assert!(!is_dropped_payload_of_seq(
            &dropped(seq - 1),
            PRESENCE_PAYLOAD_KIND,
            &peer,
            seq
        ));
    }
}

#[test]
fn observability_decision_6_an_accepted_payload_is_judged_by_its_event_kind_and_signer_alone() {
    for case in 0..CASES {
        let peer = format!("{case:010x}");
        let other_peer = format!("{:010x}", case + 1);
        let accepted = |kind, peer: &str| {
            built_line(PAYLOAD_ACCEPTED_EVENT, &payload_fields(kind, peer, case))
        };

        assert!(is_accepted_payload_of(
            &accepted(PRESENCE_PAYLOAD_KIND, &peer),
            PRESENCE_PAYLOAD_KIND,
            &peer
        ));
        assert!(!is_accepted_payload_of(
            &accepted(DEPARTURE_KIND, &peer),
            PRESENCE_PAYLOAD_KIND,
            &peer
        ));
        assert!(!is_accepted_payload_of(
            &accepted(PRESENCE_PAYLOAD_KIND, &other_peer),
            PRESENCE_PAYLOAD_KIND,
            &peer
        ));
        let dropped = built_line(
            PAYLOAD_DROPPED_EVENT,
            &payload_fields(PRESENCE_PAYLOAD_KIND, &peer, case),
        );
        assert!(!is_accepted_payload_of(
            &dropped,
            PRESENCE_PAYLOAD_KIND,
            &peer
        ));
    }
}

#[test]
fn observability_decision_6_a_request_is_acknowledged_only_when_its_event_kind_and_outcome_say_so()
{
    for case in 0..CASES {
        let other_kind = format!("{INTRODUCE_KIND}-{case}");
        let other_outcome = format!("{FAILED_OUTCOME}-{case}");
        let sent = |event, kind: &str, outcome: &str| {
            built_line(
                event,
                &[(KIND_FIELD, json!(kind)), (OUTCOME_FIELD, json!(outcome))],
            )
        };

        assert!(is_acknowledged_request_of_kind(
            &sent(REQUEST_SENT_EVENT, MESSAGE_KIND, ACKNOWLEDGED_OUTCOME),
            MESSAGE_KIND
        ));
        assert!(!is_acknowledged_request_of_kind(
            &sent(REQUEST_SENT_EVENT, INTRODUCE_KIND, ACKNOWLEDGED_OUTCOME),
            MESSAGE_KIND
        ));
        assert!(!is_acknowledged_request_of_kind(
            &sent(REQUEST_SENT_EVENT, &other_kind, ACKNOWLEDGED_OUTCOME),
            MESSAGE_KIND
        ));
        assert!(!is_acknowledged_request_of_kind(
            &sent(REQUEST_SENT_EVENT, MESSAGE_KIND, FAILED_OUTCOME),
            MESSAGE_KIND
        ));
        assert!(!is_acknowledged_request_of_kind(
            &sent(REQUEST_SENT_EVENT, MESSAGE_KIND, &other_outcome),
            MESSAGE_KIND
        ));
        assert!(!is_acknowledged_request_of_kind(
            &sent(PAYLOAD_ACCEPTED_EVENT, MESSAGE_KIND, ACKNOWLEDGED_OUTCOME),
            MESSAGE_KIND
        ));
    }
}

#[test]
fn observability_decision_9_the_snapshot_of_the_nodes_start_is_a_counters_line_of_that_moment_alone()
 {
    for case in 0..CASES {
        let other_moment = format!("{REBIND_MOMENT}-{case}");
        let snapshot = |event, moment: &str| built_line(event, &[(MOMENT_FIELD, json!(moment))]);

        assert!(is_counters_snapshot_of_moment(
            &snapshot(COUNTERS_EVENT, NODE_START_MOMENT),
            NODE_START_MOMENT
        ));
        assert!(!is_counters_snapshot_of_moment(
            &snapshot(COUNTERS_EVENT, REBIND_MOMENT),
            NODE_START_MOMENT
        ));
        assert!(!is_counters_snapshot_of_moment(
            &snapshot(COUNTERS_EVENT, &other_moment),
            NODE_START_MOMENT
        ));
        assert!(!is_counters_snapshot_of_moment(
            &snapshot(PAYLOAD_ACCEPTED_EVENT, NODE_START_MOMENT),
            NODE_START_MOMENT
        ));
    }
}

/// The instant the card is killed at, as the sender's wall clock read it.
const KILLED_AT: WallMs = WallMs(10_000);
/// A wall-clock reading before the kill.
const BEFORE_THE_KILL_MS: u64 = 9_000;
/// A wall-clock reading, and a seq, after the kill.
const AFTER_THE_KILL_MS: u64 = 12_000;
/// The wall-clock reading the card's new Presence is written at.
const NEW_PRESENCE_WALL_MS: u64 = 13_000;
/// The seq of the card's new Presence, above the kill's instant.
const NEW_PRESENCE_SEQ: u64 = 12_500;
/// The monotonic reading the sender accepts the card's new Presence at.
const NEW_PRESENCE_MONO_MS: u64 = 50_000;
/// The id of the Message a test sends, as the send result names it.
const SENT_ID: &str = "message-sent";
/// The id of a Message a test's sender acknowledged that the send result does not name.
const OTHER_ID: &str = "message-other";
/// The label a test gives its sender's events.
const SENDER: &str = "the sender";
/// The key of a send result holding the id of the Message it sent (spec 3.10).
const MESSAGE_ID_KEY: &str = "id";
/// How many spec seconds after the new Presence the first seeded case writes the late acknowledgement of the Message sent.
const FIRST_LATE_ACKNOWLEDGEMENT_SPEC_SECONDS: u64 = 5;
/// How many milliseconds after the new Presence the first seeded case writes the acknowledgement of the other Message.
const FIRST_OTHER_ACKNOWLEDGEMENT_MS: u64 = 100;

/// The sender's events directory holding the lines, written in one events file of the run `MEMBER_RUN`.
fn sender_events(label: &str, lines: &[String]) -> (PathBuf, MemberEvents) {
    let traces = fresh_directory_of_this_process_in(&std::env::temp_dir(), label).unwrap();
    fs::write(
        traces.join(format!(
            "20261112T225914Z-{MEMBER_RUN}-estafette.events.jsonl"
        )),
        lines.concat(),
    )
    .unwrap();
    let events = MemberEvents::new(SENDER, &traces);
    (traces, events)
}

/// The sender's line of an event about a payload the card signed, stamped and written as given.
fn payload_line(
    event: &str,
    card: &SecretKey,
    kind: &str,
    (mono_ms, wall_ms): (u64, u64),
    seq: u64,
) -> String {
    line_text(
        mono_ms,
        wall_ms,
        event,
        &payload_fields(kind, &short_id_text(card), seq),
    )
}

/// The sender's line recording that the recipient acknowledged the Message of that id.
fn message_acknowledged(id: &str, mono_ms: u64) -> String {
    line_text(
        mono_ms,
        mono_ms,
        REQUEST_SENT_EVENT,
        &[
            (KIND_FIELD, json!(MESSAGE_KIND)),
            (MESSAGE_FIELD, json!(id)),
            (OUTCOME_FIELD, json!(ACKNOWLEDGED_OUTCOME)),
        ],
    )
}

/// The lines of a sender that accepted the card's new Presence after the kill, after the wrong lines the judge must pass over, each at a monotonic reading far before the right one.
fn sender_lines_after_the_kill(card: &SecretKey, acknowledgements: &[String]) -> Vec<String> {
    let other_card = SecretKey::from_bytes(&[8; 32]);
    let after_the_kill = AFTER_THE_KILL_MS;
    let mut lines = vec![
        payload_line(
            PAYLOAD_ACCEPTED_EVENT,
            card,
            PRESENCE_PAYLOAD_KIND,
            (1_000, BEFORE_THE_KILL_MS),
            after_the_kill,
        ),
        payload_line(
            PAYLOAD_ACCEPTED_EVENT,
            &other_card,
            PRESENCE_PAYLOAD_KIND,
            (1_100, after_the_kill),
            after_the_kill,
        ),
        payload_line(
            PAYLOAD_ACCEPTED_EVENT,
            card,
            PRESENCE_PAYLOAD_KIND,
            (1_200, after_the_kill),
            KILLED_AT.0,
        ),
        payload_line(
            PAYLOAD_ACCEPTED_EVENT,
            card,
            DEPARTURE_KIND,
            (1_300, after_the_kill),
            after_the_kill,
        ),
        payload_line(
            PAYLOAD_DROPPED_EVENT,
            card,
            PRESENCE_PAYLOAD_KIND,
            (1_400, after_the_kill),
            after_the_kill,
        ),
        payload_line(
            PAYLOAD_ACCEPTED_EVENT,
            card,
            PRESENCE_PAYLOAD_KIND,
            (NEW_PRESENCE_MONO_MS, NEW_PRESENCE_WALL_MS),
            NEW_PRESENCE_SEQ,
        ),
    ];
    lines.extend_from_slice(acknowledgements);
    lines
}

/// Whether the delivery of the Message sent counts as held within the spec's second of the card's new Presence: nothing in the judging panicked.
fn delivery_held(label: &str, acknowledgements: &[String]) -> bool {
    let card = SecretKey::from_bytes(&[7; 32]);
    let (traces, events) =
        sender_events(label, &sender_lines_after_the_kill(&card, acknowledgements));
    let sent = json!({ "result": { (MESSAGE_ID_KEY): SENT_ID } });

    let held = catch_unwind(AssertUnwindSafe(|| {
        let accepted = new_presence_accepted(&events, card.public(), KILLED_AT);
        assert_acknowledged_promptly_after(&events, &accepted, &sent);
    }))
    .is_ok();
    remove_scratch(&traces).unwrap();
    held
}

/// The line of the Message's acknowledgement that many milliseconds after the new Presence.
fn acknowledged_after_new_presence(id: &str, milliseconds: u64) -> String {
    message_acknowledged(id, NEW_PRESENCE_MONO_MS.saturating_add(milliseconds))
}

/// The spec's second between a new Presence and the delivery, in milliseconds.
fn spec_second_in_milliseconds() -> u64 {
    u64::try_from(SPEC_DELIVERED_WITHIN_OF_NEW_PRESENCE.as_millis()).unwrap()
}

#[test]
fn spec_3_15_test_18_the_second_counts_from_the_new_presence_of_the_card_stamped_and_written_after_the_kill()
 {
    for case in 0..CASES {
        let just_inside_the_second =
            acknowledged_after_new_presence(SENT_ID, spec_second_in_milliseconds() - 1 - case);

        assert!(delivery_held(
            &format!("test-18-counted-from-{case}"),
            &[just_inside_the_second]
        ));
    }
}

#[test]
fn spec_3_15_test_18_a_message_acknowledged_a_whole_second_after_the_new_presence_is_not_prompt() {
    for case in 0..CASES {
        let at_the_second =
            acknowledged_after_new_presence(SENT_ID, spec_second_in_milliseconds() + case);

        assert!(!delivery_held(
            &format!("test-18-the-second-{case}"),
            &[at_the_second]
        ));
    }
}

#[test]
fn spec_3_15_test_18_only_the_acknowledgement_of_the_message_sent_counts() {
    for case in 0..CASES {
        let late = acknowledged_after_new_presence(
            SENT_ID,
            (FIRST_LATE_ACKNOWLEDGEMENT_SPEC_SECONDS + case) * spec_second_in_milliseconds(),
        );
        let other_at_once =
            acknowledged_after_new_presence(OTHER_ID, FIRST_OTHER_ACKNOWLEDGEMENT_MS + case);

        assert!(!delivery_held(
            &format!("test-18-the-message-sent-{case}"),
            &[other_at_once, late]
        ));
    }
}

/// The wall-clock reading in milliseconds the first seeded case of the counters-snapshot judge is due at.
const FIRST_DUE_MS: u64 = 20_000;
/// The milliseconds between the instants two seeded cases are due at.
const DUE_GAP_MS: u64 = 7;
/// The wall-clock reading in milliseconds the first seeded case of the span test starts from.
const FIRST_SINCE_MS: u64 = 1_794_524_353_720;
/// The span in milliseconds of the first seeded case of the span test.
const FIRST_SPAN_MS: u64 = 60_000;
/// The milliseconds by which each seeded case's span exceeds the case before.
const SPAN_GAP_MS: u64 = 13;

/// The events line at the wall-clock reading, read back by the trace reader.
fn built_line_at(event: &str, wall_ms: u64) -> TraceLine {
    parse_trace_lines(
        line_text(0, wall_ms, event, &[]).as_bytes(),
        WritingProcess::Ended,
    )
    .unwrap()
    .remove(0)
}

#[test]
fn observability_decision_13_a_counters_snapshot_proves_time_passed_only_at_or_after_the_instant() {
    for case in 0..CASES {
        let due = WallMs(FIRST_DUE_MS + case * DUE_GAP_MS);

        assert!(is_counters_snapshot_at_or_after(
            &built_line_at(COUNTERS_EVENT, due.0),
            due
        ));
        assert!(is_counters_snapshot_at_or_after(
            &built_line_at(COUNTERS_EVENT, due.0 + 1),
            due
        ));
        assert!(!is_counters_snapshot_at_or_after(
            &built_line_at(COUNTERS_EVENT, due.0 - 1),
            due
        ));
        assert!(!is_counters_snapshot_at_or_after(
            &built_line_at(PAYLOAD_ACCEPTED_EVENT, due.0 + 1),
            due
        ));
    }
}

#[test]
fn observability_decision_13_a_wall_clock_reading_after_a_span_is_the_reading_and_the_span_in_milliseconds()
 {
    for case in 0..CASES {
        let since = WallMs(FIRST_SINCE_MS + case);
        let span_ms = FIRST_SPAN_MS + case * SPAN_GAP_MS;

        assert_eq!(
            wall_after(since, Duration::from_millis(span_ms)),
            WallMs(since.0 + span_ms)
        );
    }
}
