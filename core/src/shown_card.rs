//! The card a member shows: the one text file it links, judged and cut in two as the others get it, and what a member met says of itself.

use std::fmt;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use jiff::tz::TimeZone;
use serde_json::{Map, Value};
use tokio::task::spawn_blocking;

use crate::card::{DESCRIPTION_FIELD, PUBLIC_MAX_BYTES};
use crate::clock::{MonotonicTime, before_deadline, later_by};
use crate::local_time::local_time_text;

/// The field of the public mapping that holds what follows the first line of a card.
const CARD_FIELD: &str = "card";
/// The field of the public mapping that holds when a card was last changed.
const WRITTEN_FIELD: &str = "written";
/// How the name of a card's file ends.
const CARD_FILE_NAME_ENDING: &str = "card.md";
/// The longest a join, a start or the call of a tool waits for the end of a look at a card's file.
pub(crate) const LOOK_ENDS_WITHIN: Duration = Duration::from_secs(5);
/// The cause told of a file whose first look has not ended in time.
const NOT_READ_IN_TIME: &str = "it was not read within 5 seconds";
/// The cause told of a path at which something other than a file stands.
const NO_REGULAR_FILE: &str = "it is no regular file";
/// The quotes that JSON puts around a text.
const JSON_QUOTES_BYTES: usize = 2;
/// What Markdown puts before the text of a heading.
const HEADING_MARK: char = '#';

/// The zone this machine tells its time in now.
pub type TimeZoneNow = Arc<dyn Fn() -> TimeZone + Send + Sync>;

/// A good card as it travels: the compact JSON of its first line, all that follows it, and when it was changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CardText(Vec<u8>);

impl CardText {
    /// The card of the text, changed at the time told, or why the text is none.
    fn of(text: &str, written: String) -> Result<Self, CardFault> {
        let (first_line, rest) = cut_in_two(text);
        if first_line.is_empty() {
            return Err(CardFault::Blank);
        }
        let mut public = Map::new();
        public.insert(DESCRIPTION_FIELD.to_owned(), first_line.into());
        if !rest.is_empty() {
            public.insert(CARD_FIELD.to_owned(), rest.into());
        }
        public.insert(WRITTEN_FIELD.to_owned(), written.into());
        let json = Value::Object(public).to_string().into_bytes();
        match json.len().saturating_sub(PUBLIC_MAX_BYTES) {
            0 => Ok(Self(json)),
            excess => Err(CardFault::TooLong {
                bytes: bytes_to_shorten(first_line, rest, excess),
                excess,
            }),
        }
    }

    /// The public mapping that shows the card, exactly the bytes that travel.
    pub(crate) fn json(&self) -> &[u8] {
        &self.0
    }
}

/// The bytes that what follows the first line takes on its way, and with them the first line's where cutting all that follows it would not make room.
fn bytes_to_shorten(first_line: &str, rest: &str, excess: usize) -> usize {
    let rest = bytes_on_the_way(rest);
    if excess <= rest {
        rest
    } else {
        rest.saturating_add(bytes_on_the_way(first_line))
    }
}

/// The bytes the text takes in JSON, the quotes around it left out.
fn bytes_on_the_way(text: &str) -> usize {
    Value::from(text)
        .to_string()
        .len()
        .saturating_sub(JSON_QUOTES_BYTES)
}

/// The words of the first line that has some, none in a blank text, and all that follows that line, nothing where that is blank.
fn cut_in_two(text: &str) -> (&str, &str) {
    let mut rest = text;
    while let Some((line, following)) = rest.split_once('\n') {
        rest = following;
        let words = words_of(line);
        if !words.is_empty() {
            return (words, if rest.trim().is_empty() { "" } else { rest });
        }
    }
    (words_of(rest), "")
}

/// The line without the heading marks and blanks before it and the blanks after it.
fn words_of(line: &str) -> &str {
    line.trim_start_matches(|character: char| {
        character == HEADING_MARK || character.is_whitespace()
    })
    .trim_end()
}

/// The file a member links as its card, with its last good text and the refusal that stands since.
pub struct LinkedCard {
    path: PathBuf,
    time_zone: TimeZoneNow,
    /// The file last read whole, none while nothing that stands at the path can be read.
    judged: Option<StandingFile>,
    last_good: Option<CardText>,
    refusal: Option<CardRefused>,
}

impl LinkedCard {
    /// Links the file at the path whatever it holds now, keeping the refusal of a file that is no card or was not read within `LOOK_ENDS_WITHIN` on the clock.
    pub async fn whatever_stands_at(
        path: PathBuf,
        time_zone: TimeZoneNow,
        clock: &dyn MonotonicTime,
    ) -> Self {
        let unread = Self {
            path: path.clone(),
            time_zone: Arc::clone(&time_zone),
            judged: None,
            last_good: None,
            refusal: Some(CardRefused {
                path: path.clone(),
                fault: CardFault::Unreadable {
                    cause: NOT_READ_IN_TIME.to_owned(),
                },
            }),
        };
        before_deadline(
            clock,
            Some(later_by(clock.now(), LOOK_ENDS_WITHIN)),
            spawn_blocking(move || Self::read_now(path, time_zone)),
        )
        .await
        .and_then(Result::ok)
        .unwrap_or(unread)
    }

    /// Links the file at the path as it is read now.
    fn read_now(path: PathBuf, time_zone: TimeZoneNow) -> Self {
        let mut linked = Self {
            path,
            time_zone,
            judged: None,
            last_good: None,
            refusal: None,
        };
        linked.look();
        linked
    }

    /// Links the file at the path when it holds a card now.
    ///
    /// # Errors
    /// `CardRefused` when the file is no card or was not read within `LOOK_ENDS_WITHIN` on the clock.
    pub async fn good_at(
        path: PathBuf,
        time_zone: TimeZoneNow,
        clock: &dyn MonotonicTime,
    ) -> Result<Self, CardRefused> {
        let linked = Self::whatever_stands_at(path, time_zone, clock).await;
        match linked.refusal {
            Some(refusal) => Err(refusal),
            None => Ok(linked),
        }
    }

    /// Judges the file again when it is not the one last read or has changed since.
    pub(crate) fn look(&mut self) {
        match StandingFile::at(&self.path) {
            Ok(file) if self.judged.as_ref() == Some(&file) => {}
            Ok(file) => match file.bytes() {
                Ok(bytes) => {
                    self.take(self.judged_text(&bytes, &file));
                    self.judged = Some(file);
                }
                Err(fault) => self.take_unread(fault),
            },
            Err(fault) => self.take_unread(fault),
        }
    }

    /// Takes the fault of a file that no byte was read of, which is looked at anew next time whatever has changed.
    fn take_unread(&mut self, fault: CardFault) {
        self.judged = None;
        self.take(Err(fault));
    }

    /// Takes a good card as the last one, or keeps why the file is none.
    fn take(&mut self, judged: Result<CardText, CardFault>) {
        match judged {
            Ok(card) => {
                self.last_good = Some(card);
                self.refusal = None;
            }
            Err(fault) => {
                self.refusal = Some(CardRefused {
                    path: self.path.clone(),
                    fault,
                });
            }
        }
    }

    /// The card the bytes of the file make, or why they make none.
    fn judged_text(&self, bytes: &[u8], file: &StandingFile) -> Result<CardText, CardFault> {
        let text = str::from_utf8(bytes).map_err(|_not_utf8| CardFault::NotUtf8)?;
        CardText::of(
            text,
            local_time_text(unix_ms(file.changed), (self.time_zone)()),
        )
    }

    /// The text the file held when it was last a card, none when it never was.
    pub(crate) const fn last_good(&self) -> Option<&CardText> {
        self.last_good.as_ref()
    }

    /// Why the file as it stands is no card, none while it is one.
    pub(crate) const fn refusal(&self) -> Option<&CardRefused> {
        self.refusal.as_ref()
    }
}

/// The file a card's path leads to, links followed, as it stands before a byte of it is read.
#[derive(PartialEq, Eq)]
struct StandingFile {
    resolved: PathBuf,
    device: u64,
    inode: u64,
    size: u64,
    changed: SystemTime,
}

impl StandingFile {
    /// The file the path leads to, or why a card is not read from it.
    fn at(path: &Path) -> Result<Self, CardFault> {
        if !path.is_absolute() {
            return Err(CardFault::NotNamedAsACard);
        }
        let resolved = path
            .canonicalize()
            .map_err(|failure| unreadable(&failure))?;
        if !is_named_as_a_card(&resolved) {
            return Err(CardFault::NotNamedAsACard);
        }
        let file = fs::metadata(&resolved).map_err(|failure| unreadable(&failure))?;
        if !file.is_file() {
            return Err(CardFault::Unreadable {
                cause: NO_REGULAR_FILE.to_owned(),
            });
        }
        let changed = file.modified().map_err(|failure| unreadable(&failure))?;
        Ok(Self {
            resolved,
            device: file.dev(),
            inode: file.ino(),
            size: file.len(),
            changed,
        })
    }

    /// All that the file holds.
    fn bytes(&self) -> Result<Vec<u8>, CardFault> {
        fs::read(&self.resolved).map_err(|failure| unreadable(&failure))
    }
}

/// Whether the name at the end of the path ends as a card's does.
fn is_named_as_a_card(path: &Path) -> bool {
    path.file_name().is_some_and(|name| {
        name.as_encoded_bytes()
            .ends_with(CARD_FILE_NAME_ENDING.as_bytes())
    })
}

/// The fault of a file that the failure keeps from being read.
fn unreadable(failure: &io::Error) -> CardFault {
    CardFault::Unreadable {
        cause: failure.to_string(),
    }
}

/// The time in milliseconds since the Unix epoch, a time before it standing for the epoch.
fn unix_ms(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|since| u64::try_from(since.as_millis()).ok())
        .unwrap_or_default()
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

#[cfg(test)]
pub(crate) mod tests {
    use std::time::Duration;

    use jiff::tz::Offset;
    use serde_json::json;

    use super::*;
    use crate::clock::RuntimeClock;

    /// 2026-12-26T22:39:49 in the zone of the Unix epoch, as a file's time of change.
    const CHANGED_AT: Duration = Duration::from_secs(1_798_324_789);
    const CHANGED_AT_AS_TOLD_HERE: &str = "2026-12-27T00:39:49+02:00";
    const TEST_ZONE_OFFSET_SECONDS: i32 = 7_200;
    const CARD_NAME: &str = "anna.card.md";

    /// The zone every card of a test is told in.
    pub fn test_zone() -> TimeZoneNow {
        Arc::new(|| TimeZone::fixed(Offset::from_seconds(TEST_ZONE_OFFSET_SECONDS).unwrap()))
    }

    /// A directory of one test for the files it links.
    pub struct CardDirectory(PathBuf);

    impl CardDirectory {
        pub fn new(tag: &str) -> Self {
            Self(
                crate::this_process_directory::fresh_directory_of_this_process_in(
                    &std::env::temp_dir(),
                    &format!("card-{tag}"),
                )
                .unwrap(),
            )
        }

        /// The path of the name in this directory.
        pub fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }

        /// The path of the name, whose file now holds the text and was changed at the time since the Unix epoch.
        pub fn file(&self, name: &str, text: impl AsRef<[u8]>, changed: Duration) -> PathBuf {
            let path = self.path(name);
            write_changed_at(&path, text, changed);
            path
        }
    }

    impl Drop for CardDirectory {
        fn drop(&mut self) {
            crate::scratch_removal::remove_when_the_test_ends(&self.0);
        }
    }

    /// Writes the text to the file in place and sets its time of change.
    pub fn write_changed_at(path: &Path, text: impl AsRef<[u8]>, changed: Duration) {
        std::fs::write(path, text).unwrap();
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(UNIX_EPOCH.checked_add(changed).unwrap())
            .unwrap();
    }

    /// What the future ends with, on a runtime of its own.
    fn ended<Ending>(future: impl Future<Output = Ending>) -> Ending {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(future)
    }

    /// The card linked at the path, when it is good now.
    fn good_card_at(path: &Path) -> Result<LinkedCard, CardRefused> {
        ended(LinkedCard::good_at(
            path.to_owned(),
            test_zone(),
            &RuntimeClock,
        ))
    }

    /// What travels of the card the file holds.
    fn travelling(path: &Path) -> Value {
        let linked = good_card_at(path).unwrap();
        serde_json::from_slice(linked.last_good().unwrap().json()).unwrap()
    }

    #[test]
    fn a_card_travels_as_its_first_line_all_that_follows_it_and_its_time_of_change() {
        let directory = CardDirectory::new("cut-in-two");

        for (text, description, card) in [
            (
                "\n \t\n # # Anna, builds bridges \t\nAsk me about steel.\n\n## Now\n",
                "Anna, builds bridges",
                "Ask me about steel.\n\n## Now\n",
            ),
            ("Anna\r\nsteel\r\n", "Anna", "steel\r\n"),
            ("#\n# Anna\nsteel", "Anna", "steel"),
        ] {
            let path = directory.file(CARD_NAME, text, CHANGED_AT);

            assert_eq!(
                travelling(&path),
                json!({
                    "description": description,
                    "card": card,
                    "written": CHANGED_AT_AS_TOLD_HERE,
                }),
                "{text:?}"
            );
        }
    }

    #[test]
    fn a_card_of_one_line_has_nothing_that_follows_it() {
        let directory = CardDirectory::new("one-line");

        for text in ["Anna", "# Anna\n", "\nAnna\n \n\n"] {
            let path = directory.file(CARD_NAME, text, CHANGED_AT);

            assert_eq!(
                travelling(&path),
                json!({"description": "Anna", "written": CHANGED_AT_AS_TOLD_HERE}),
                "{text:?}"
            );
        }
    }

    /// The sentence that refuses the file at the path as a card.
    fn refusal_of(path: &Path) -> String {
        good_card_at(path).err().unwrap().to_string()
    }

    #[test]
    fn a_blank_card_is_refused_as_empty() {
        let directory = CardDirectory::new("blank");

        for text in ["", "\n \t\r\n", "#\n ## \n"] {
            let path = directory.file(CARD_NAME, text, CHANGED_AT);

            assert_eq!(
                refusal_of(&path),
                format!(
                    "The card {} is empty; its first line is what others see beside your name.",
                    path.display()
                ),
                "{text:?}"
            );
        }
    }

    #[test]
    fn a_card_that_is_not_utf_8_is_refused_as_such() {
        let directory = CardDirectory::new("not-utf-8");
        let path = directory.file(CARD_NAME, b"Anna\n\xff\xfe", CHANGED_AT);

        assert_eq!(
            refusal_of(&path),
            format!("The card {} is not text in UTF-8.", path.display())
        );
    }

    #[test]
    fn a_card_that_cannot_be_read_is_refused_with_the_cause() {
        let directory = CardDirectory::new("unreadable");
        let absent = directory.path(CARD_NAME);
        let a_directory = directory.path("folder.card.md");
        std::fs::create_dir(&a_directory).unwrap();

        for (path, cause) in [
            (absent, "No such file or directory (os error 2)"),
            (a_directory, "it is no regular file"),
        ] {
            assert_eq!(
                refusal_of(&path),
                format!("The card {} cannot be read: {cause}.", path.display())
            );
        }
    }

    #[test]
    fn a_file_whose_own_name_is_no_cards_or_whose_path_is_not_whole_is_refused_unread() {
        let directory = CardDirectory::new("names");
        let secret = directory.file(".env", b"\xffKEY=1", CHANGED_AT);
        let link_named_as_a_card = directory.path(CARD_NAME);
        std::os::unix::fs::symlink(&secret, &link_named_as_a_card).unwrap();

        for path in [
            secret,
            link_named_as_a_card,
            PathBuf::from("anna.card.md"),
            directory.file("anna.md", "Anna", CHANGED_AT),
        ] {
            assert_eq!(
                refusal_of(&path),
                format!(
                    "A card's file is given by its whole path and its name ends in card.md; {} is not.",
                    path.display()
                )
            );
        }
    }

    #[test]
    fn a_link_of_any_name_to_a_file_named_as_a_card_is_read() {
        let directory = CardDirectory::new("link");
        let card = directory.file("card.md", "Anna", CHANGED_AT);
        let link = directory.path("whoami");
        std::os::unix::fs::symlink(&card, &link).unwrap();

        assert_eq!(travelling(&link)[DESCRIPTION_FIELD], "Anna");
    }

    const SPEC_PUBLIC_CAP_BYTES: usize = 3072;
    const JSON_AROUND_THE_REST: &str =
        r#"{"card":"","description":"Anna","written":"2026-12-27T00:39:49+02:00"}"#;
    const JSON_AROUND_ONE_LINE: &str =
        r#"{"description":"","written":"2026-12-27T00:39:49+02:00"}"#;

    /// Every character a test fills a card with, beside the bytes it takes on its way.
    const FILLERS: [(char, usize); 7] = [
        ('a', 1),
        ('"', 2),
        ('\\', 2),
        ('\u{1}', 6),
        ('é', 2),
        ('語', 3),
        ('🦀', 4),
    ];

    /// A text that takes exactly the bytes on its way, as much of it as can be made of the filler.
    fn text_of_bytes(bytes: usize, (filler, each): (char, usize)) -> String {
        format!(
            "{}{}",
            filler.to_string().repeat(bytes.checked_div(each).unwrap()),
            "a".repeat(bytes.checked_rem(each).unwrap())
        )
    }

    /// The sentence that tells how many bytes a card takes, the room for them and the difference.
    fn too_long(path: &Path, bytes: usize, room: usize, excess: usize) -> String {
        format!(
            "The card {} takes {bytes} bytes on its way and there is room for {room}; shorten it by {excess}.",
            path.display()
        )
    }

    /// The public mapping of the largest card, as the member that links it sends it.
    pub fn largest_card_as_it_travels() -> Vec<u8> {
        let directory = CardDirectory::new("largest");
        let room = SPEC_PUBLIC_CAP_BYTES
            .checked_sub(JSON_AROUND_THE_REST.len())
            .unwrap();
        let text = format!("Anna\n{}", text_of_bytes(room, ('語', 3)));
        let path = directory.file(CARD_NAME, text, CHANGED_AT);
        let linked = good_card_at(&path).unwrap();
        linked.last_good().unwrap().json().to_vec()
    }

    #[test]
    fn the_largest_card_fills_the_public_mapping_whole_and_one_byte_more_is_refused() {
        let directory = CardDirectory::new("room");
        let room = SPEC_PUBLIC_CAP_BYTES - JSON_AROUND_THE_REST.len();

        for filler in FILLERS {
            let largest = text_of_bytes(room, filler);
            let path = directory.file(CARD_NAME, format!("Anna\n{largest}"), CHANGED_AT);
            let linked = good_card_at(&path).unwrap();
            assert_eq!(
                linked.last_good().unwrap().json().len(),
                SPEC_PUBLIC_CAP_BYTES,
                "{filler:?}"
            );
            assert_eq!(travelling(&path)["card"], largest, "{filler:?}");

            for excess in [1, 700] {
                let path = directory.file(
                    CARD_NAME,
                    format!("Anna\n{largest}{}", "a".repeat(excess)),
                    CHANGED_AT,
                );
                assert_eq!(
                    refusal_of(&path),
                    too_long(&path, room + excess, room, excess),
                    "{filler:?}"
                );
            }
        }
    }

    #[test]
    fn a_first_line_past_the_room_is_counted_with_what_follows_it() {
        let directory = CardDirectory::new("long-first-line");
        let room = SPEC_PUBLIC_CAP_BYTES - JSON_AROUND_ONE_LINE.len();
        let at_the_room = directory.file(CARD_NAME, "語".repeat(room / 3), CHANGED_AT);
        assert_eq!(
            travelling(&at_the_room)["description"],
            "語".repeat(room / 3)
        );

        let path = directory.file(CARD_NAME, "a".repeat(room + 5), CHANGED_AT);
        assert_eq!(refusal_of(&path), too_long(&path, room + 5, room, 5));

        let room = SPEC_PUBLIC_CAP_BYTES - JSON_AROUND_THE_REST.len() + "Anna".len();
        let bytes = room + 1 + "steel".len();
        let path = directory.file(
            CARD_NAME,
            format!("{}\nsteel", "a".repeat(room + 1)),
            CHANGED_AT,
        );
        assert_eq!(
            refusal_of(&path),
            too_long(&path, bytes, room, bytes - room)
        );
    }

    const A_SECOND: Duration = Duration::from_secs(1);

    /// The first line of the last good text of the linked card, and the sentence that refuses the file as it stands.
    fn standing(linked: &LinkedCard) -> (String, Option<String>) {
        let public: Value = serde_json::from_slice(linked.last_good().unwrap().json()).unwrap();
        (
            public[DESCRIPTION_FIELD].as_str().unwrap().to_owned(),
            linked.refusal().map(ToString::to_string),
        )
    }

    #[test]
    fn the_last_good_card_stands_beside_the_refusal_of_a_later_state_until_a_good_one_follows() {
        let directory = CardDirectory::new("last-good");
        let path = directory.file(CARD_NAME, "Anna", CHANGED_AT);
        let mut linked = good_card_at(&path).unwrap();
        assert_eq!(standing(&linked), ("Anna".to_owned(), None));

        std::fs::rename(&path, directory.path("aside")).unwrap();
        linked.look();
        assert_eq!(
            standing(&linked),
            ("Anna".to_owned(), Some(refusal_of(&path)))
        );

        directory.file(CARD_NAME, b"\xff", CHANGED_AT + A_SECOND);
        linked.look();
        assert_eq!(
            standing(&linked),
            ("Anna".to_owned(), Some(refusal_of(&path)))
        );

        directory.file(CARD_NAME, "Anna, back", CHANGED_AT + A_SECOND * 2);
        linked.look();
        assert_eq!(standing(&linked), ("Anna, back".to_owned(), None));
    }

    #[test]
    fn the_file_is_read_again_when_its_time_its_size_or_the_file_at_the_path_differs_and_not_otherwise()
     {
        let directory = CardDirectory::new("looked-at");
        let path = directory.file(CARD_NAME, "Anna 1", CHANGED_AT);
        let mut linked = good_card_at(&path).unwrap();
        let mut first_line_after = |change: &dyn Fn()| {
            change();
            linked.look();
            standing(&linked)
        };

        let read_again = first_line_after(&|| write_changed_at(&path, "Anna 2", CHANGED_AT));
        assert_eq!(read_again, ("Anna 1".to_owned(), None), "nothing differs");

        let later = CHANGED_AT + A_SECOND;
        let read_again = first_line_after(&|| write_changed_at(&path, "Anna 3", later));
        assert_eq!(read_again.0, "Anna 3", "the time differs");

        let read_again = first_line_after(&|| write_changed_at(&path, "Anna 44", later));
        assert_eq!(read_again.0, "Anna 44", "the size differs");

        let moved_in = directory.file("new.card.md", "Anna 55", later);
        let read_again = first_line_after(&|| std::fs::rename(&moved_in, &path).unwrap());
        assert_eq!(read_again.0, "Anna 55", "another file was moved into place");
    }

    #[test]
    fn a_refused_file_is_read_once_what_kept_it_from_being_a_card_is_gone() {
        let directory = CardDirectory::new("mended");
        let named_wrong = directory.file("anna.md", "Anna", CHANGED_AT);
        let link = directory.path("whoami");
        std::os::unix::fs::symlink(&named_wrong, &link).unwrap();
        let mut linked = ended(LinkedCard::whatever_stands_at(
            link.clone(),
            test_zone(),
            &RuntimeClock,
        ));
        assert_eq!(linked.refusal().unwrap().fault, CardFault::NotNamedAsACard);

        let card = directory.path(CARD_NAME);
        std::fs::rename(&named_wrong, &card).unwrap();
        std::fs::rename(&link, directory.path("old link")).unwrap();
        std::os::unix::fs::symlink(&card, &link).unwrap();
        set_mode(&card, 0o000);
        linked.look();
        assert_eq!(
            linked.refusal().unwrap().fault,
            CardFault::Unreadable {
                cause: "Permission denied (os error 13)".to_owned()
            }
        );

        set_mode(&card, 0o600);
        linked.look();
        assert_eq!(standing(&linked), ("Anna".to_owned(), None));
    }

    /// Sets who may read and write the file.
    fn set_mode(path: &Path, mode: u32) {
        std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
    }
}
