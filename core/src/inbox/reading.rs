use std::num::NonZeroU64;
use std::sync::{Mutex, PoisonError};

use jiff::tz::TimeZone;
use serde::Serialize;

use crate::inbox::buffer::InboxFrame;
use crate::inbox::socket::InboxSocket;
use crate::local_time::local_time_text;

/// How many of the messages that came since the last reading one answers at most.
const MOST_NEW_MESSAGES: NonZeroU64 = NonZeroU64::MIN.saturating_add(19);
/// How many characters an answer holds at most, unless its newest message alone holds more.
const MOST_ANSWER_CHARACTERS: usize = 40_000;
/// The longest text an answer is around its messages.
const LONGEST_AROUND_MESSAGES: &str = r#"{"messages":[],"earlier":18446744073709551615}"#;

/// The number of the newest message the readings of one session have told of.
#[derive(Default)]
pub struct ReadingPlace(Mutex<u64>);

/// What one reading of the inbox answers, oldest first, with how many messages it left out, silent where it left out none.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct InboxReading {
    messages: Vec<MessageRead>,
    #[serde(skip_serializing_if = "Option::is_none")]
    earlier: Option<NonZeroU64>,
}

/// One message as a reading tells it, with the time it arrived here.
#[derive(Debug, PartialEq, Eq, Serialize)]
struct MessageRead {
    from: String,
    at: String,
    body: String,
}

impl MessageRead {
    /// The message of the frame, its arrival told in the zone.
    fn of(frame: InboxFrame, zone: &TimeZone) -> Self {
        Self {
            from: frame.from,
            at: local_time_text(frame.received_at, zone.clone()),
            body: frame.body,
        }
    }

    /// How many characters the message adds to an answer, the comma before it included.
    fn characters(&self) -> usize {
        serde_json::to_string(self)
            .map_or(usize::MAX, |text| text.chars().count().saturating_add(1))
    }
}

impl ReadingPlace {
    /// Reads what came since the last reading, or with a number that many of the newest messages, told before or not, and moves the place past all that came.
    pub fn read(
        &self,
        inbox: &InboxSocket,
        last: Option<NonZeroU64>,
        zone: &TimeZone,
    ) -> InboxReading {
        let mut place = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let (frames, newest) = inbox.newest_frames(last.unwrap_or(MOST_NEW_MESSAGES));
        let after = last.map_or(*place, |last| {
            (*place).min(newest.saturating_sub(last.get()))
        });
        *place = newest;
        drop(place);
        let messages = newest_that_fit(
            frames
                .into_iter()
                .filter(|frame| frame.seq() > after)
                .map(|frame| MessageRead::of(frame, zone))
                .collect(),
        );
        let told = u64::try_from(messages.len()).unwrap_or(u64::MAX);
        InboxReading {
            messages,
            earlier: NonZeroU64::new(newest.saturating_sub(after).saturating_sub(told)),
        }
    }
}

/// The newest of the messages that one answer holds, the newest one whatever its length.
fn newest_that_fit(mut messages: Vec<MessageRead>) -> Vec<MessageRead> {
    let mut room = MOST_ANSWER_CHARACTERS.saturating_sub(LONGEST_AROUND_MESSAGES.len());
    let fitting = messages
        .iter()
        .rev()
        .take_while(|message| {
            let left = room.checked_sub(message.characters());
            room = left.unwrap_or_default();
            left.is_some()
        })
        .count()
        .max(1);
    messages.split_off(messages.len().saturating_sub(fitting))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::num::NonZeroU64;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    use jiff::tz::{Offset, TimeZone};

    use super::{InboxReading, MOST_ANSWER_CHARACTERS, ReadingPlace};
    use crate::inbox::buffer::ReceivedMessage;
    use crate::inbox::socket::InboxSocket;
    use crate::inbox::socket::tests::{scratch_directories, started};
    use crate::seeded_draws::Draws;

    const SEEDED_CASES: u64 = 60;
    const STEPS_OF_A_CASE: usize = 12;
    const MOST_ARRIVING_AT_ONCE: usize = 30;
    const LONGEST_DRAWN_BODY: usize = 4_000;
    const MOST_ASKED_FOR: u64 = 70;
    const SPEC_MOST_NEW: usize = 20;
    /// What an answer may leave unused though one more message were just too long: the longest text around the messages.
    const SPARE_CHARACTERS: usize = 46;
    const MESSAGES_OF_THE_RACE: u64 = 20_000;
    const READERS_OF_THE_RACE: usize = 3;

    /// 2026-12-26T22:39:49.999 in the zone of the Unix epoch.
    const ARRIVED_AT: u64 = 1_798_324_789_999;

    fn zone() -> TimeZone {
        TimeZone::fixed(Offset::from_seconds(7_200).unwrap())
    }

    fn receive(inbox: &InboxSocket, body: String) {
        let _attached = inbox.publish(ReceivedMessage {
            id: [0; 16],
            from: "ben".to_owned(),
            body,
            sent_at: 0,
            received_at: ARRIVED_AT,
        });
    }

    fn bodies(reading: &InboxReading) -> Vec<&str> {
        reading
            .messages
            .iter()
            .map(|message| message.body.as_str())
            .collect()
    }

    fn left_out(reading: &InboxReading) -> usize {
        reading
            .earlier
            .map_or(0, |earlier| usize::try_from(earlier.get()).unwrap())
    }

    fn characters(reading: &InboxReading) -> usize {
        serde_json::to_string(reading).unwrap().chars().count()
    }

    fn characters_of_a_message(body: &str) -> usize {
        let message = serde_json::json!({
            "from": "ben",
            "at": "2026-12-27T00:39:49+02:00",
            "body": body
        });
        message.to_string().chars().count().saturating_add(1)
    }

    #[tokio::test]
    async fn five_tools_decision_12_a_message_is_told_by_its_sender_the_local_time_it_arrived_and_its_text()
     {
        let inbox = started(&scratch_directories("reading-shape"));
        receive(&inbox, "hello".to_owned());

        let reading = ReadingPlace::default().read(&inbox, None, &zone());

        assert_eq!(
            serde_json::to_string(&reading).unwrap(),
            r#"{"messages":[{"from":"ben","at":"2026-12-27T00:39:49+02:00","body":"hello"}]}"#
        );
    }

    #[tokio::test]
    async fn five_tools_decision_12_a_message_longer_than_a_whole_answer_is_told_alone_when_it_is_the_newest()
     {
        let inbox = started(&scratch_directories("reading-longest"));
        let place = ReadingPlace::default();
        let longest = "é".repeat(MOST_ANSWER_CHARACTERS);
        receive(&inbox, "before".to_owned());
        receive(&inbox, longest.clone());

        let reading = place.read(&inbox, None, &zone());

        assert_eq!(bodies(&reading), [longest.as_str()]);
        assert_eq!(left_out(&reading), 1);
        assert_eq!(bodies(&place.read(&inbox, None, &zone())), [""; 0]);
    }

    #[tokio::test]
    async fn five_tools_decision_12_each_reading_tells_the_newest_that_it_may_and_counts_the_rest()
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
                let last = (draws.pick(&[true, false]))
                    .then(|| 1 + draws.below(NonZeroU64::new(MOST_ASKED_FOR).unwrap()));

                let reading = place.read(&inbox, last.and_then(NonZeroU64::new), &zone());

                let most = last.map_or(SPEC_MOST_NEW, |last| usize::try_from(last).unwrap());
                let due_from = last.map_or(told_through, |_asked| {
                    told_through.min(arrived.len().saturating_sub(most))
                });
                let told = reading.messages.len();
                let first_told = arrived.len() - told;
                assert_eq!(bodies(&reading), &arrived[first_told..], "case {case}");
                assert_eq!(
                    told + left_out(&reading),
                    arrived.len() - due_from,
                    "case {case}"
                );
                assert!(told <= most, "case {case}: {told} of at most {most}");
                assert!(
                    characters(&reading) <= MOST_ANSWER_CHARACTERS || told == 1,
                    "case {case}: {} characters",
                    characters(&reading)
                );
                if told < most && first_told > due_from {
                    let with_one_more =
                        characters(&reading) + characters_of_a_message(&arrived[first_told - 1]);
                    assert!(
                        told > 0 && with_one_more + SPARE_CHARACTERS > MOST_ANSWER_CHARACTERS,
                        "case {case}: {told} told where one more would fit"
                    );
                }
                told_through = arrived.len();
            }
        }
    }

    #[tokio::test]
    async fn five_tools_decision_12_a_message_that_arrives_while_the_inbox_is_read_is_told_or_counted_once()
     {
        let inbox = started(&scratch_directories("reading-race"));
        let place = ReadingPlace::default();
        let has_all_arrived = AtomicBool::new(false);
        let readings = Mutex::new(Vec::new());
        let read_until_all_arrived = || {
            loop {
                let is_the_last = has_all_arrived.load(Ordering::Acquire);
                let reading = place.read(&inbox, None, &zone());
                readings.lock().unwrap().push(reading);
                if is_the_last {
                    return;
                }
            }
        };

        std::thread::scope(|threads| {
            for _reader in 0..READERS_OF_THE_RACE {
                threads.spawn(read_until_all_arrived);
            }
            for number in 0..MESSAGES_OF_THE_RACE {
                receive(&inbox, number.to_string());
            }
            has_all_arrived.store(true, Ordering::Release);
        });

        let readings = readings.into_inner().unwrap();
        let told: Vec<&str> = readings.iter().flat_map(bodies).collect();
        let distinct: BTreeSet<&str> = told.iter().copied().collect();
        let counted: usize = readings.iter().map(left_out).sum();
        assert_eq!(distinct.len(), told.len(), "a message was told twice");
        assert_eq!(
            told.len() + counted,
            usize::try_from(MESSAGES_OF_THE_RACE).unwrap()
        );
    }
}
