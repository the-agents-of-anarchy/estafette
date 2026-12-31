use std::collections::VecDeque;

use serde::{Serialize, Serializer};

use crate::handle::AnnouncedHandle;
use crate::wire::{MessageId, message_id_text};

pub(crate) const INBOX_BUFFER_CAPACITY: usize = 1000;
const FIRST_SEQ: u64 = 1;

/// The five fields of a received message, spec D31, and the name that its receiver had asked for as it took it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivedMessage {
    pub id: MessageId,
    pub to: AnnouncedHandle,
    pub from: String,
    pub body: String,
    pub sent_at: u64,
    pub received_at: u64,
}

/// A received message numbered for the life of the process, as spec 3.11 serializes it, which leaves out whom it was sent to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InboxFrame {
    seq: u64,
    #[serde(serialize_with = "message_id_as_text")]
    id: MessageId,
    #[serde(skip)]
    to: AnnouncedHandle,
    pub(super) from: String,
    pub(super) body: String,
    sent_at: u64,
    pub(super) received_at: u64,
}

impl InboxFrame {
    /// The number the buffer gave this frame.
    #[must_use]
    pub const fn seq(&self) -> u64 {
        self.seq
    }

    /// The id of the message this frame carries.
    #[must_use]
    pub const fn id(&self) -> MessageId {
        self.id
    }

    /// This frame as it is serialized for a client that asks whose the server is.
    pub(super) fn naming_its_recipient(&self) -> FrameNamingItsRecipient<'_> {
        FrameNamingItsRecipient {
            frame: self,
            to: self.to.as_str(),
        }
    }
}

/// A frame with the name its message was sent to beside its other fields.
#[derive(Serialize)]
pub(super) struct FrameNamingItsRecipient<'frame> {
    #[serde(flatten)]
    frame: &'frame InboxFrame,
    to: &'frame str,
}

/// Writes the message id as the text the inbox, a send result and the events file give it.
fn message_id_as_text<S: Serializer>(id: &MessageId, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&message_id_text(*id))
}

/// The last `INBOX_BUFFER_CAPACITY` received frames of one process, replayable from any `since`.
#[derive(Debug)]
pub(super) struct InboxBuffer {
    frames: VecDeque<InboxFrame>,
    next_seq: u64,
}

impl InboxBuffer {
    /// An empty buffer whose first frame will carry seq 1.
    #[must_use]
    pub(super) fn new() -> Self {
        Self {
            frames: VecDeque::with_capacity(INBOX_BUFFER_CAPACITY),
            next_seq: FIRST_SEQ,
        }
    }

    /// Numbers the message, buffers it, drops the oldest frame past capacity, and returns the frame.
    pub(super) fn push(&mut self, message: ReceivedMessage) -> InboxFrame {
        let frame = InboxFrame {
            seq: self.next_seq,
            id: message.id,
            to: message.to,
            from: message.from,
            body: message.body,
            sent_at: message.sent_at,
            received_at: message.received_at,
        };
        self.next_seq = self.next_seq.saturating_add(1);
        if self.frames.len() == INBOX_BUFFER_CAPACITY {
            self.frames.pop_front();
        }
        self.frames.push_back(frame.clone());
        frame
    }

    /// Every buffered frame with seq greater than `since`, oldest first, leaving the buffer untouched.
    #[must_use]
    pub(super) fn frames_since(&self, since: u64) -> Vec<InboxFrame> {
        self.next_frames(since, INBOX_BUFFER_CAPACITY)
    }

    /// The oldest buffered frames with seq greater than `since`, that many at most, oldest first, leaving the buffer untouched.
    #[must_use]
    pub(super) fn next_frames(&self, since: u64, most: usize) -> Vec<InboxFrame> {
        let first_newer = self.frames.partition_point(|frame| frame.seq <= since);
        self.frames
            .range(first_newer..)
            .take(most)
            .cloned()
            .collect()
    }

    /// The seq of the newest frame pushed, 0 before the first.
    #[must_use]
    pub(super) const fn newest_seq(&self) -> u64 {
        self.next_seq.saturating_sub(FIRST_SEQ)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(in crate::inbox) const SENT_AT_BASE: u64 = 1_000;
    pub(in crate::inbox) const RECEIVED_AT_BASE: u64 = 2_000;

    pub(in crate::inbox) fn message_number(n: u64) -> ReceivedMessage {
        ReceivedMessage {
            id: u128::from(n).to_be_bytes(),
            to: "ben".parse().unwrap(),
            from: format!("from-{n}"),
            body: format!("body-{n}"),
            sent_at: SENT_AT_BASE.saturating_add(n),
            received_at: RECEIVED_AT_BASE.saturating_add(n),
        }
    }

    fn buffer_after_pushes(count: u64) -> InboxBuffer {
        let mut buffer = InboxBuffer::new();
        for n in 1..=count {
            buffer.push(message_number(n));
        }
        buffer
    }

    fn seqs(frames: &[InboxFrame]) -> Vec<u64> {
        frames.iter().map(|frame| frame.seq).collect()
    }

    #[test]
    fn spec_3_11_test_11_since_3_after_5_messages_replays_4_and_5() {
        let buffer = buffer_after_pushes(5);
        assert_eq!(seqs(&buffer.frames_since(3)), vec![4, 5]);
    }

    #[test]
    fn spec_3_11_first_frame_is_seq_1_and_each_push_returns_its_numbered_frame() {
        let mut buffer = InboxBuffer::new();
        let first = buffer.push(message_number(7));
        let second = buffer.push(message_number(8));
        assert_eq!(
            (first.seq, first.id, first.body.as_str()),
            (1, u128::from(7_u8).to_be_bytes(), "body-7")
        );
        assert_eq!((second.seq, second.id), (2, u128::from(8_u8).to_be_bytes()));
        assert_eq!(buffer.frames_since(0), vec![first, second]);
    }

    #[test]
    fn spec_3_11_the_1001st_push_drops_seq_1() {
        let buffer = buffer_after_pushes(1001);
        let replayed = seqs(&buffer.frames_since(0));
        assert_eq!(replayed.len(), INBOX_BUFFER_CAPACITY);
        assert_eq!(replayed.first(), Some(&2));
        assert_eq!(replayed.last(), Some(&1001));
    }

    #[test]
    fn spec_3_11_since_older_than_the_buffer_replays_from_the_oldest_frame() {
        let buffer = buffer_after_pushes(1500);
        let replayed = seqs(&buffer.frames_since(10));
        assert_eq!(replayed.first(), Some(&501));
        assert_eq!(replayed.last(), Some(&1500));
    }

    #[test]
    fn spec_3_11_since_at_or_past_the_newest_seq_replays_nothing() {
        let buffer = buffer_after_pushes(5);
        assert_eq!(seqs(&buffer.frames_since(5)), Vec::<u64>::new());
        assert_eq!(seqs(&buffer.frames_since(99)), Vec::<u64>::new());
    }

    #[test]
    fn spec_3_11_a_replay_between_pushes_removes_nothing_and_numbering_goes_on() {
        let mut buffer = buffer_after_pushes(3);
        assert_eq!(seqs(&buffer.frames_since(0)), vec![1, 2, 3]);
        let next = buffer.push(message_number(4));
        assert_eq!(next.seq, 4);
        assert_eq!(seqs(&buffer.frames_since(0)), vec![1, 2, 3, 4]);
    }

    #[test]
    fn spec_3_11_frame_serializes_as_the_six_key_json_object() {
        const MESSAGE_ID: &str = "0193a5d2-7c41-7e0a-9b3f-4d5e6f708192";
        let mut buffer = InboxBuffer::new();
        let frame = buffer.push(ReceivedMessage {
            id: uuid::Uuid::parse_str(MESSAGE_ID).unwrap().into_bytes(),
            to: "ben".parse().unwrap(),
            from: "ana".to_owned(),
            body: "hello".to_owned(),
            sent_at: 1_700_000_000_123,
            received_at: 1_700_000_000_456,
        });
        assert_eq!(
            serde_json::to_value(&frame).unwrap(),
            serde_json::json!({
                "seq": 1,
                "id": MESSAGE_ID,
                "from": "ana",
                "body": "hello",
                "sent_at": 1_700_000_000_123_u64,
                "received_at": 1_700_000_000_456_u64,
            })
        );
    }
}
