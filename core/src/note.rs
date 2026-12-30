//! What is unusual about an answer of a tool, told in the one note that an answer holds: a closed list, joined so that it reads as sentences.

use std::fmt;
use std::num::NonZeroU64;

use serde::{Serialize, Serializer};

use crate::errors::{ErrorCode, NoHostAnswers};
use crate::handle::Handle;
use crate::inbox::buffer::INBOX_BUFFER_CAPACITY;
use crate::shown_card::CardRefused;

/// What stands between two notes that are parts of one sentence.
const BETWEEN_PARTS: &str = "; ";
/// What stands between the last part of a sentence and the whole sentence after it.
const AFTER_THE_LAST_PART: &str = ". ";
/// What stands between two notes of whole sentences.
const BETWEEN_SENTENCES: &str = " ";

/// One thing that is unusual about an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    /// The answer names members at whose end nothing picks up messages.
    UnattachedMembers,
    /// Nothing takes up the messages of this session itself.
    NothingTakesUpMessages,
    /// This member's own card is refused.
    OwnCardRefused(CardRefused),
    /// The others know this member by another name than the one it asked for.
    KnownByAnotherName { asked_for: Handle, known_as: String },
    /// Whom a session can meet whose network names no host.
    NetworkWithoutAHost { reach: String },
    /// No host answers a session that has met nobody.
    NoHostAnswers(NoHostAnswers),
    /// So many messages went before the inbox was read.
    MessagesWentUnread { count: NonZeroU64 },
    /// Fewer of the last messages are given than were asked for.
    FewerOfTheLast { asked_for: NonZeroU64, given: u64 },
    /// Nobody keeps the member of this session.
    AnotherMemberAfterARestart,
    /// This session has left the network to a later one of its key.
    Superseded,
}

impl Note {
    /// Whether the note is whole sentences, each with its capital and its period, where it is else a part that others of one sentence can stand beside.
    const fn is_whole_sentences(&self) -> bool {
        match self {
            Self::NothingTakesUpMessages
            | Self::OwnCardRefused(_)
            | Self::AnotherMemberAfterARestart
            | Self::Superseded => true,
            Self::UnattachedMembers
            | Self::KnownByAnotherName { .. }
            | Self::NetworkWithoutAHost { .. }
            | Self::NoHostAnswers(_)
            | Self::MessagesWentUnread { .. }
            | Self::FewerOfTheLast { .. } => false,
        }
    }
}

impl fmt::Display for Note {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnattachedMembers => formatter.write_str(
                "a member under `not_attached` reads its messages only when it next looks",
            ),
            Self::NothingTakesUpMessages => formatter
                .write_str("Nothing takes up your messages here: read `inbox` whenever you pause."),
            Self::OwnCardRefused(refusal) => refusal.fmt(formatter),
            Self::KnownByAnotherName {
                asked_for,
                known_as,
            } => write!(
                formatter,
                "another {name} is here, so the others know you as {known_as}; join again as {name}",
                name = asked_for.as_str()
            ),
            Self::NetworkWithoutAHost { reach } => formatter.write_str(reach),
            Self::NoHostAnswers(no_host_answers) => no_host_answers.fmt(formatter),
            Self::MessagesWentUnread { count } => write!(
                formatter,
                "messages that went before you read them: {count}; only the last {INBOX_BUFFER_CAPACITY} are kept"
            ),
            Self::FewerOfTheLast { asked_for, given } => write!(
                formatter,
                "not all of the last {asked_for} could be given: these are the newest {given}"
            ),
            Self::AnotherMemberAfterARestart => {
                formatter.write_str("You will be another member after a restart.")
            }
            Self::Superseded => ErrorCode::Superseded.fmt(formatter),
        }
    }
}

/// Everything that is unusual about one answer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Notes(Vec<Note>);

impl Notes {
    /// Whether nothing is unusual.
    pub const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// These notes after the further one, where there is one.
    pub fn after(mut self, first: Option<Note>) -> Self {
        self.0.splice(..0, first);
        self
    }

    /// These notes and those after them.
    pub fn and(mut self, further: Self) -> Self {
        self.0.extend(further.0);
        self
    }

    /// How many characters these notes add at most to an answer that holds others, as its text writes them.
    pub fn most_characters_beside_others(&self) -> usize {
        if self.is_empty() {
            0
        } else {
            serde_json::to_string(self).map_or(usize::MAX, |text| {
                text.chars().count().saturating_add(BETWEEN_PARTS.len())
            })
        }
    }
}

impl FromIterator<Note> for Notes {
    fn from_iter<Every: IntoIterator<Item = Note>>(notes: Every) -> Self {
        Self(notes.into_iter().collect())
    }
}

impl fmt::Display for Notes {
    /// The parts as one sentence, then the whole sentences, so that each note begins as it does alone.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (sentences, parts): (Vec<&Note>, Vec<&Note>) =
            self.0.iter().partition(|note| note.is_whole_sentences());
        let told: Vec<String> = [
            joined(&parts, BETWEEN_PARTS),
            joined(&sentences, BETWEEN_SENTENCES),
        ]
        .into_iter()
        .filter(|text| !text.is_empty())
        .collect();
        formatter.write_str(&told.join(AFTER_THE_LAST_PART))
    }
}

/// The notes in their order, with the text between each two.
fn joined(notes: &[&Note], between: &str) -> String {
    notes
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<String>>()
        .join(between)
}

impl Serialize for Notes {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::argument_shown::PathInARefusal;
    use crate::errors::tests::doctor_beside_a_keeper;
    use crate::mcp::tests::NOTE_WITHOUT_A_HOST;
    use crate::session_start::reach_of_a_handed_key_without_a_host;
    use crate::shown_card::CardFault;

    /// How many notes one answer of these tests holds at most: more than any tool gives.
    const MOST_AT_ONCE: usize = 4;

    const SOME_WENT_UNREAD: NonZeroU64 = NonZeroU64::new(5).unwrap();
    const MORE_THAN_ONE: NonZeroU64 = NonZeroU64::new(3).unwrap();

    /// The note that follows in a list of every kind there is, which a new kind does not compile without.
    fn next_kind(note: &Note) -> Option<Note> {
        match note {
            Note::UnattachedMembers => Some(Note::NothingTakesUpMessages),
            Note::NothingTakesUpMessages => {
                Some(Note::OwnCardRefused(refusal_for(CardFault::Blank)))
            }
            Note::OwnCardRefused(_) => Some(Note::KnownByAnotherName {
                asked_for: "anna".parse().unwrap(),
                known_as: "anna-2".to_owned(),
            }),
            Note::KnownByAnotherName { .. } => Some(Note::NetworkWithoutAHost {
                reach: NOTE_WITHOUT_A_HOST.to_owned(),
            }),
            Note::NetworkWithoutAHost { .. } => Some(Note::NoHostAnswers(NoHostAnswers {
                doctor: doctor_beside_a_keeper(),
            })),
            Note::NoHostAnswers(_) => Some(Note::MessagesWentUnread {
                count: SOME_WENT_UNREAD,
            }),
            Note::MessagesWentUnread { .. } => Some(Note::FewerOfTheLast {
                asked_for: MORE_THAN_ONE,
                given: 1,
            }),
            Note::FewerOfTheLast { .. } => Some(Note::AnotherMemberAfterARestart),
            Note::AnotherMemberAfterARestart => Some(Note::Superseded),
            Note::Superseded => None,
        }
    }

    fn refusal_for(fault: CardFault) -> CardRefused {
        CardRefused {
            path: PathInARefusal::Shown("/cards/anna.card.md".into()),
            fault,
        }
    }

    /// Every note there is: one of each kind, and each other text that a kind can have.
    fn every_note() -> Vec<Note> {
        let faults = [
            CardFault::Unreadable {
                cause: "No such file or directory (os error 2)".to_owned(),
            },
            CardFault::NotUtf8,
            CardFault::TooLong {
                bytes: 3100,
                excess: 51,
            },
            CardFault::TooLargeToRead { bytes: 1_048_577 },
            CardFault::NotNamedAsACard,
        ];
        std::iter::successors(Some(Note::UnattachedMembers), next_kind)
            .chain(faults.map(|fault| Note::OwnCardRefused(refusal_for(fault))))
            .chain(
                [
                    reach_of_a_handed_key_without_a_host(),
                    NOTE_WITHOUT_A_HOST.replace(
                        "members kept with you",
                        "sessions that ask the same keeper here",
                    ),
                ]
                .map(|reach| Note::NetworkWithoutAHost { reach }),
            )
            .collect()
    }

    /// Every list of that many different notes, in every order.
    fn every_order_of(length: usize) -> Vec<Vec<Note>> {
        (0..length).fold(vec![Vec::new()], |lists, _nth| {
            lists
                .iter()
                .flat_map(|shorter| {
                    every_note()
                        .into_iter()
                        .filter(|note| !shorter.contains(note))
                        .map(|note| [shorter.clone(), vec![note]].concat())
                })
                .collect()
        })
    }

    #[test]
    fn every_note_is_a_part_with_a_small_letter_and_no_period_or_sentences_with_a_capital_and_a_period()
     {
        for note in every_note() {
            let text = note.to_string();
            let begins_with_a_capital = text.starts_with(char::is_uppercase);
            assert_eq!(begins_with_a_capital, text.ends_with('.'), "{text}");
        }
    }

    #[test]
    fn a_note_alone_is_told_as_it_stands() {
        for note in every_note() {
            assert_eq!(
                Notes::from_iter([note.clone()]).to_string(),
                note.to_string()
            );
        }
    }

    #[test]
    fn notes_joined_in_any_order_stand_whole_and_each_begins_after_what_its_first_letter_asks_for()
    {
        for notes in (2..=MOST_AT_ONCE).flat_map(every_order_of) {
            let told = Notes::from_iter(notes.clone()).to_string();

            for note in &notes {
                let text = note.to_string();
                let (before, _after) = told
                    .split_once(&text)
                    .unwrap_or_else(|| panic!("{text:?} does not stand in {told:?}"));
                let follows_well = if text.starts_with(char::is_uppercase) {
                    before.ends_with(". ")
                } else {
                    before.ends_with("; ")
                };
                assert!(before.is_empty() || follows_well, "{text:?} in {told:?}");
            }
        }
    }
}
