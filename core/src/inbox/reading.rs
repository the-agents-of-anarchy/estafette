use std::num::NonZeroU64;
use std::sync::{Mutex, PoisonError};

use jiff::tz::TimeZone;
use serde::Serialize;

use crate::inbox::buffer::InboxFrame;
use crate::inbox::socket::InboxSocket;
use crate::local_time::local_time_text;
use crate::note::{Note, Notes};

/// How many of the messages not told yet one reading tells at most.
const MOST_NEW_MESSAGES: usize = 20;
/// How many characters an answer holds at most, unless one message alone holds more.
const MOST_ANSWER_CHARACTERS: usize = 40_000;
/// How many of those are kept free for what an answer holds around its messages, the note of the reading itself among it: chosen, above the longest there is.
const CHARACTERS_AROUND_MESSAGES: usize = 200;

/// The number of the newest message that the readings of one session have told, its looks back apart.
#[derive(Default)]
pub struct ReadingPlace(Mutex<u64>);

/// What one reading of the inbox answers, oldest first, with how many messages still wait and what the reader could not know, each silent where there is nothing to tell.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct InboxReading {
    messages: Vec<MessageRead>,
    #[serde(skip_serializing_if = "Option::is_none")]
    more: Option<NonZeroU64>,
    #[serde(rename = "note", skip_serializing_if = "Notes::is_empty")]
    notes: Notes,
}

/// One message as a reading tells it, with the time it arrived here.
#[derive(Debug, PartialEq, Eq, Serialize)]
struct MessageRead {
    from: String,
    at: String,
    message: String,
}

impl MessageRead {
    /// The message of the frame, its arrival told in the zone.
    fn of(frame: InboxFrame, zone: &TimeZone) -> Self {
        Self {
            from: frame.from,
            at: local_time_text(frame.received_at, zone.clone()),
            message: frame.body,
        }
    }

    /// How many characters the message adds to an answer, the comma before it included.
    fn characters(&self) -> usize {
        serde_json::to_string(self)
            .map_or(usize::MAX, |text| text.chars().count().saturating_add(1))
    }
}

impl ReadingPlace {
    /// Reads the oldest messages not told yet, or with a number looks back at that many of the newest, told before or not, with the further notes after its own, for which it leaves room.
    pub fn read(
        &self,
        inbox: &InboxSocket,
        last: Option<NonZeroU64>,
        zone: &TimeZone,
        further: Notes,
    ) -> InboxReading {
        match last {
            None => self.next(inbox, zone, further),
            Some(last) => look_back(inbox, last, zone, further),
        }
    }

    /// Reads the oldest messages not told yet, as many as one answer holds beside the further notes, and moves the place past them.
    fn next(&self, inbox: &InboxSocket, zone: &TimeZone, further: Notes) -> InboxReading {
        let mut place = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let (frames, newest) = inbox.next_frames(*place, MOST_NEW_MESSAGES);
        let before_the_first = frames
            .first()
            .map_or(*place, |first| first.seq().saturating_sub(1));
        let went_unread = NonZeroU64::new(before_the_first.saturating_sub(*place));
        let messages = as_many_as_fit(frames, zone, &further);
        *place = before_the_first.saturating_add(count_of(&messages));
        InboxReading {
            more: NonZeroU64::new(newest.saturating_sub(*place)),
            notes: further.after(went_unread.map(|count| Note::MessagesWentUnread { count })),
            messages,
        }
    }
}

/// Reads that many of the newest messages, or the newest of them that one answer holds beside the further notes and the inbox keeps, with a note where those are fewer than all.
fn look_back(
    inbox: &InboxSocket,
    last: NonZeroU64,
    zone: &TimeZone,
    further: Notes,
) -> InboxReading {
    let (mut frames, newest) = inbox.newest_frames(last);
    frames.reverse();
    let mut messages = as_many_as_fit(frames, zone, &further);
    messages.reverse();
    let told = count_of(&messages);
    InboxReading {
        messages,
        more: None,
        notes: further.after(
            (told < newest.min(last.get())).then_some(Note::FewerOfTheLast {
                asked_for: last,
                given: told,
            }),
        ),
    }
}

/// The messages of the frames, from the first on, that one answer holds beside the further notes, the first whatever its length.
fn as_many_as_fit(frames: Vec<InboxFrame>, zone: &TimeZone, further: &Notes) -> Vec<MessageRead> {
    let mut room = MOST_ANSWER_CHARACTERS
        .saturating_sub(CHARACTERS_AROUND_MESSAGES)
        .saturating_sub(further.most_characters_beside_others());
    frames
        .into_iter()
        .map(|frame| MessageRead::of(frame, zone))
        .enumerate()
        .take_while(|(nth, message)| {
            let left = room.checked_sub(message.characters());
            room = left.unwrap_or_default();
            left.is_some() || *nth == 0
        })
        .map(|(_nth, message)| message)
        .collect()
}

/// How many messages there are, as the inbox counts them.
fn count_of(messages: &[MessageRead]) -> u64 {
    u64::try_from(messages.len()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::num::NonZeroU64;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    use jiff::tz::{Offset, TimeZone};
    use serde_json::{Value, json};

    use super::ReadingPlace;
    use crate::inbox::buffer::ReceivedMessage;
    use crate::inbox::socket::InboxSocket;
    use crate::inbox::socket::tests::{scratch_directories, started};
    use crate::note::Notes;
    use crate::seeded_draws::Draws;

    const SEEDED_CASES: u64 = 60;
    const STEPS_OF_A_CASE: usize = 12;
    const MOST_ARRIVING_AT_ONCE: usize = 30;
    const LONGEST_DRAWN_BODY: usize = 4_000;
    const MOST_ASKED_FOR: u64 = 70;
    const SPEC_MOST_AT_ONCE: usize = 20;
    const SPEC_MOST_CHARACTERS: usize = 40_000;
    const SPEC_MESSAGES_KEPT: usize = 1000;
    /// How many characters an answer may leave unused though one more message were just too long: chosen, above the longest text around the messages.
    const SPARE_CHARACTERS: usize = 200;
    const READERS_OF_THE_RACE: usize = 3;

    /// 2026-12-26T22:39:49.999 in the zone of the Unix epoch.
    const ARRIVED_AT: u64 = 1_798_324_789_999;

    fn receive(inbox: &InboxSocket, body: String) {
        let _attached = inbox.publish(ReceivedMessage {
            id: [0; 16],
            to: "anna".parse().unwrap(),
            from: "ben".to_owned(),
            body,
            sent_at: 0,
            received_at: ARRIVED_AT,
        });
    }

    /// What the reading answers, as text, which must be what an agent gets.
    fn read(place: &ReadingPlace, inbox: &InboxSocket, last: Option<u64>) -> String {
        let zone = TimeZone::fixed(Offset::from_seconds(7_200).unwrap());
        serde_json::to_string(&place.read(
            inbox,
            last.and_then(NonZeroU64::new),
            &zone,
            Notes::default(),
        ))
        .unwrap()
    }

    fn json_of(reading: &str) -> Value {
        serde_json::from_str(reading).unwrap()
    }

    fn bodies(reading: &Value) -> Vec<String> {
        reading["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|message| message["message"].as_str().unwrap().to_owned())
            .collect()
    }

    fn characters_of_a_message(body: &str) -> usize {
        json!({ "from": "ben", "at": "2026-12-27T00:39:49+02:00", "message": body })
            .to_string()
            .chars()
            .count()
            .saturating_add(1)
    }

    /// Requires that the answer keeps the limit, or holds one message alone, and that the next message, where it left one out, would have passed the limit.
    fn assert_holds_as_much_as_fits(case: u64, reading: &str, told: usize, next: Option<&String>) {
        let characters = reading.chars().count();
        assert!(
            characters <= SPEC_MOST_CHARACTERS || told == 1,
            "case {case}: {characters} characters"
        );
        if let Some(next) = next {
            let with_the_next = characters.saturating_add(characters_of_a_message(next));
            assert!(
                told > 0 && with_the_next.saturating_add(SPARE_CHARACTERS) > SPEC_MOST_CHARACTERS,
                "case {case}: {told} told where one more would fit"
            );
        }
    }

    #[tokio::test]
    async fn five_tools_decision_12_a_message_is_told_by_its_sender_the_local_time_it_arrived_and_its_text()
     {
        let inbox = started(&scratch_directories("reading-shape"));
        receive(&inbox, "hello".to_owned());

        assert_eq!(
            read(&ReadingPlace::default(), &inbox, None),
            r#"{"messages":[{"from":"ben","at":"2026-12-27T00:39:49+02:00","message":"hello"}]}"#
        );
    }

    #[tokio::test]
    async fn five_tools_decision_12_a_message_longer_than_a_whole_answer_is_told_alone_in_its_turn()
    {
        let inbox = started(&scratch_directories("reading-longest"));
        let place = ReadingPlace::default();
        let longest = "é".repeat(SPEC_MOST_CHARACTERS);
        for body in ["before", &longest, "after"] {
            receive(&inbox, body.to_owned());
        }

        let readings = [(); 4].map(|()| json_of(&read(&place, &inbox, None)));

        assert_eq!(
            readings.each_ref().map(bodies),
            [
                vec!["before".to_owned()],
                vec![longest],
                vec!["after".to_owned()],
                Vec::new()
            ]
        );
        assert_eq!(
            readings.map(|reading| reading["more"].clone()),
            [json!(2), json!(1), Value::Null, Value::Null]
        );
    }

    #[tokio::test]
    async fn five_tools_decision_12_each_message_is_told_once_the_oldest_first_and_a_look_back_moves_nothing()
     {
        for case in 0..SEEDED_CASES {
            let inbox = started(&scratch_directories(&format!("reading-{case}")));
            let place = ReadingPlace::default();
            let mut draws = Draws::seeded(case);
            let mut arrived: Vec<String> = Vec::new();
            let mut told_through = 0;
            for _step in 0..STEPS_OF_A_CASE {
                for _message in 0..draws.usize_through(MOST_ARRIVING_AT_ONCE) {
                    let unit = draws.pick(&["a", "é", "\"", "\n"]);
                    let length = draws.usize_through(LONGEST_DRAWN_BODY);
                    let body = format!("{}:{}", arrived.len(), unit.repeat(length));
                    receive(&inbox, body.clone());
                    arrived.push(body);
                }
                let last = draws
                    .pick(&[true, false])
                    .then(|| 1 + draws.below(NonZeroU64::new(MOST_ASKED_FOR).unwrap()));

                let reading = read(&place, &inbox, last);

                let answer = json_of(&reading);
                let told = bodies(&answer).len();
                if let Some(last) = last {
                    let asked = usize::try_from(last).unwrap().min(arrived.len());
                    let first_told = arrived.len() - told;
                    assert_eq!(bodies(&answer), &arrived[first_told..], "case {case}");
                    let next = (told < asked).then(|| &arrived[first_told - 1]);
                    assert_holds_as_much_as_fits(case, &reading, told, next);
                    assert_eq!(
                        answer["note"],
                        next.map_or(Value::Null, |_left_out| json!(format!(
                            "not all of the last {last} could be given: these are the newest {told}"
                        ))),
                        "case {case}"
                    );
                    assert_eq!(answer["more"], Value::Null, "case {case}");
                } else {
                    let waiting = &arrived[told_through..];
                    assert_eq!(bodies(&answer), &waiting[..told], "case {case}");
                    let next = (told < SPEC_MOST_AT_ONCE)
                        .then(|| waiting.get(told))
                        .flatten();
                    assert!(told <= SPEC_MOST_AT_ONCE, "case {case}: {told}");
                    assert_holds_as_much_as_fits(case, &reading, told, next);
                    let more = waiting.len() - told;
                    assert_eq!(
                        answer["more"],
                        if more == 0 { Value::Null } else { json!(more) },
                        "case {case}"
                    );
                    assert_eq!(answer["note"], Value::Null, "case {case}");
                    told_through += told;
                }
            }
        }
    }

    #[tokio::test]
    async fn five_tools_decision_12_messages_that_went_before_anyone_read_them_are_counted_once_in_a_note()
     {
        const WENT_UNREAD: usize = 5;
        let inbox = started(&scratch_directories("reading-overrun"));
        let place = ReadingPlace::default();
        receive(&inbox, "read in time".to_owned());
        read(&place, &inbox, None);
        for number in 0..WENT_UNREAD + SPEC_MESSAGES_KEPT {
            receive(&inbox, number.to_string());
        }

        let looked_back = json_of(&read(&place, &inbox, Some(1)));
        let first = json_of(&read(&place, &inbox, None));
        let second = json_of(&read(&place, &inbox, None));

        assert_eq!(looked_back["note"], Value::Null);
        assert_eq!(bodies(&first)[0], WENT_UNREAD.to_string());
        assert_eq!(first["more"], json!(SPEC_MESSAGES_KEPT - SPEC_MOST_AT_ONCE));
        assert_eq!(
            first["note"],
            json!("messages that went before you read them: 5; only the last 1000 are kept")
        );
        assert_eq!(second["note"], Value::Null);
    }

    #[tokio::test]
    async fn five_tools_decision_12_a_message_that_arrives_while_the_inbox_is_read_is_told_once() {
        let inbox = started(&scratch_directories("reading-race"));
        let place = ReadingPlace::default();
        let has_all_arrived = AtomicBool::new(false);
        let told = Mutex::new(Vec::new());
        let read_until_all_is_told = || {
            loop {
                let may_be_the_last = has_all_arrived.load(Ordering::Acquire);
                let reading = json_of(&read(&place, &inbox, None));
                told.lock().unwrap().extend(bodies(&reading));
                if may_be_the_last && reading["more"].is_null() {
                    return;
                }
            }
        };

        std::thread::scope(|threads| {
            for _reader in 0..READERS_OF_THE_RACE {
                threads.spawn(read_until_all_is_told);
            }
            for number in 0..SPEC_MESSAGES_KEPT {
                receive(&inbox, number.to_string());
            }
            has_all_arrived.store(true, Ordering::Release);
        });

        let told = told.into_inner().unwrap();
        assert_eq!(told.len(), SPEC_MESSAGES_KEPT);
        assert_eq!(
            told.iter().collect::<BTreeSet<_>>().len(),
            SPEC_MESSAGES_KEPT
        );
    }
}
