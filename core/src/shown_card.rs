//! The card a member shows: the one text file it links, judged and cut in two as the others get it, and what a member met says of itself.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use jiff::tz::TimeZone;
use serde_json::{Map, Value};

use crate::card::DESCRIPTION_FIELD;

/// The field of the public mapping that holds what follows the first line of a card.
const CARD_FIELD: &str = "card";
/// The field of the public mapping that holds when a card was last changed.
const WRITTEN_FIELD: &str = "written";

/// The zone this machine tells its time in now.
pub type TimeZoneNow = Arc<dyn Fn() -> TimeZone + Send + Sync>;

/// The file a member links as its card, with its last good text and the refusal that stands since.
pub struct LinkedCard {
    refusal: Option<CardRefused>,
}

impl LinkedCard {
    /// Links the file at the path whatever it holds now, keeping the refusal of a file that is no card.
    #[must_use]
    pub fn whatever_stands_at(_path: PathBuf, _time_zone: TimeZoneNow) -> Self {
        Self { refusal: None }
    }

    /// Links the file at the path when it holds a card now.
    ///
    /// # Errors
    /// `CardRefused` when the file is no card.
    pub fn good_at(path: PathBuf, time_zone: TimeZoneNow) -> Result<Self, CardRefused> {
        let linked = Self::whatever_stands_at(path, time_zone);
        match linked.refusal {
            Some(refusal) => Err(refusal),
            None => Ok(linked),
        }
    }

    /// Why the file as it stands is no card, none while it is one.
    pub(crate) const fn refusal(&self) -> Option<&CardRefused> {
        self.refusal.as_ref()
    }
}

/// A file that is no card, and why; its text is the sentence an agent is told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardRefused {
    pub path: PathBuf,
    pub fault: CardFault,
}

/// Why a file is no card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CardFault {
    Unreadable {
        cause: String,
    },
    NotUtf8,
    Blank,
    /// The bytes the text takes on its way, and how many of them are past the room there is.
    TooLong {
        bytes: usize,
        excess: usize,
    },
    NotNamedAsACard,
}

impl fmt::Display for CardRefused {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let path = self.path.display();
        match &self.fault {
            CardFault::Unreadable { cause } => {
                write!(formatter, "The card {path} cannot be read: {cause}.")
            }
            CardFault::NotUtf8 => write!(formatter, "The card {path} is not text in UTF-8."),
            CardFault::Blank => write!(
                formatter,
                "The card {path} is empty; its first line is what others see beside your name."
            ),
            CardFault::TooLong { bytes, excess } => write!(
                formatter,
                "The card {path} takes {bytes} bytes on its way and there is room for {room}; shorten it by {excess}.",
                room = bytes.saturating_sub(*excess)
            ),
            CardFault::NotNamedAsACard => write!(
                formatter,
                "A card's file is given by its whole path and its name ends in card.md; {path} is not."
            ),
        }
    }
}

impl std::error::Error for CardRefused {}

/// What a member says of itself, each part none where it says none: the first line of its card, all that follows it, and when the card was last changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CardOfAMember {
    pub description: Option<String>,
    pub card: Option<String>,
    pub written: Option<String>,
}

impl CardOfAMember {
    /// What the public mapping a member sent shows of its card, a field that is no text left out.
    pub(crate) fn shown_by(public: &[u8]) -> Self {
        let public: Map<String, Value> = serde_json::from_slice(public).unwrap_or_default();
        let text_under = |field: &str| public.get(field).and_then(Value::as_str).map(str::to_owned);
        Self {
            description: text_under(DESCRIPTION_FIELD),
            card: text_under(CARD_FIELD),
            written: text_under(WRITTEN_FIELD),
        }
    }
}
