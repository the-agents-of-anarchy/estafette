//! The card a member shows: the one text file it links, judged and cut in two as the others get it, and what a member met says of itself.

#![expect(
    clippy::disallowed_methods,
    reason = "here the text that a member shows is read, by the path it was handed"
)]

use std::fmt;
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use estafette_private_entry::open_without_waiting;
use jiff::tz::TimeZone;
use serde_json::{Map, Value};
use tokio::sync::Notify;
use tokio::task::{JoinHandle, spawn_blocking};

use crate::argument_shown::{path_shown_in_a_refusal, typed_word_shown};
use crate::clock::MonotonicTime;
use crate::local_time::local_time_text;
use crate::public_mapping::{DESCRIPTION_FIELD, OWN_PUBLIC_MAX_BYTES, PublicMapping};
use crate::waited_reading::{not_read_in_time, read_in_time};

/// The field of the public mapping that holds what follows the first line of a card.
pub(crate) const CARD_FIELD: &str = "card";
/// The field of the public mapping that holds when a card was last changed.
pub(crate) const WRITTEN_FIELD: &str = "written";
/// The most members met on one network whose cards are remembered, by a session while it runs and by a keeper past its end, the longest silent being forgotten first.
pub const MOST_MEMBERS_REMEMBERED: usize = 200;
/// How long the line of a member that a keeper keeps may be without its end.
pub const LONGEST_KEPT_LINE_BYTES: usize = 8 * 1024;
/// How such a line begins, the blank space before it apart, so that a line of anything but an object tells of no member.
pub const KEPT_LINE_START: &str = "{";
/// How the name of a card's file ends.
const CARD_FILE_NAME_ENDING: &str = "card.md";
/// The most bytes read of a card's file, a larger one being refused by its size, since any card has room for far fewer.
const MOST_BYTES_READ: u64 = 1024 * 1024;
/// The cause told of a file that no longer stood at its path once it was open.
const ANOTHER_FILE_TOOK_ITS_PLACE: &str = "another file took its place while it was read";
/// The cause told of a path at which something other than a file stands.
const NO_REGULAR_FILE: &str = "it is no regular file";
/// The quotes that JSON puts around a text.
const JSON_QUOTES_BYTES: usize = 2;
/// What Markdown puts before the text of a heading.
const HEADING_MARK: char = '#';

/// The zone this machine tells its time in now.
pub type TimeZoneNow = Arc<dyn Fn() -> TimeZone + Send + Sync>;

/// A good card as it travels: its first line, all that follows it, and when it was changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CardText(PublicMapping);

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
        PublicMapping::of_a_member(public)
            .map(Self)
            .map_err(|json_bytes| {
                let excess = json_bytes.saturating_sub(OWN_PUBLIC_MAX_BYTES);
                CardFault::TooLong {
                    bytes: bytes_counted_against_the_room(first_line, rest, excess),
                    excess,
                }
            })
    }

    /// The public mapping that shows the card.
    pub(crate) fn into_mapping(self) -> PublicMapping {
        self.0
    }
}

/// The bytes that what follows the first line takes on its way, and with them the first line's where cutting all that follows it would not make room.
fn bytes_counted_against_the_room(first_line: &str, rest: &str, excess: usize) -> usize {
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

/// The disk as a look at a card's file goes to it, step by step, so that a test can hold a step or change the path before it.
pub(crate) trait CardDisk: Send + Sync {
    /// The path the path leads to, every link followed.
    fn resolve(&self, path: &Path) -> io::Result<PathBuf>;

    /// The file at the path, opened to be read, a pipe without waiting for its writer.
    fn open(&self, path: &Path) -> io::Result<File>;

    /// What stands at the path itself, a link not followed.
    fn entry(&self, path: &Path) -> io::Result<Metadata>;
}

/// The disk of this machine.
struct DiskOfThisMachine;

impl CardDisk for DiskOfThisMachine {
    fn resolve(&self, path: &Path) -> io::Result<PathBuf> {
        path.canonicalize()
    }

    fn open(&self, path: &Path) -> io::Result<File> {
        open_without_waiting(path)
    }

    fn entry(&self, path: &Path) -> io::Result<Metadata> {
        fs::symlink_metadata(path)
    }
}

/// The file a member links as its card, looked at on a thread of its own, with its last good text and the refusal that stands since; a clone is the same link.
#[derive(Clone)]
pub struct LinkedCard(Arc<Link>);

/// Where a card's file is, how it is reached, and what the looks at it have found.
struct Link {
    path: PathBuf,
    /// The path as a refusal of the file names it.
    named_as: PathBuf,
    time_zone: TimeZoneNow,
    disk: Arc<dyn CardDisk>,
    findings: Mutex<Findings>,
    look_ended: Notify,
}

/// What the looks at a card's file have found so far, and whether one is under way.
#[derive(Default)]
struct Findings {
    is_look_under_way: bool,
    /// The file last read whole, none while nothing that stands at the path can be read.
    judged: Option<StandingFile>,
    last_good: Option<CardText>,
    refusal: Option<CardRefused>,
}

impl LinkedCard {
    /// Links the file at the path whatever it holds now, keeping the refusal of a file that is no card or was not read in time on the clock.
    pub(crate) async fn whatever_stands_at(
        path: PathBuf,
        time_zone: TimeZoneNow,
        clock: &dyn MonotonicTime,
    ) -> Self {
        Self::whatever_the_disk_holds_at(path, time_zone, Arc::new(DiskOfThisMachine), clock).await
    }

    /// Links the file at the path as `whatever_stands_at` does, reaching it by the disk.
    pub(crate) async fn whatever_the_disk_holds_at(
        path: PathBuf,
        time_zone: TimeZoneNow,
        disk: Arc<dyn CardDisk>,
        clock: &dyn MonotonicTime,
    ) -> Self {
        let named_as = path.clone();
        Self::linked((path, named_as), time_zone, disk, clock).await
    }

    /// Links the file at the path of the command line, whatever stands there, its refusals naming the path where a word of that line may be repeated.
    pub(crate) async fn named_on_the_command_line(
        path: PathBuf,
        time_zone: TimeZoneNow,
        clock: &dyn MonotonicTime,
    ) -> Self {
        let named_as = typed_word_shown(&path.to_string_lossy()).into();
        let disk = Arc::new(DiskOfThisMachine);
        Self::linked((path, named_as), time_zone, disk, clock).await
    }

    /// Links the file at the first path, which its refusals name as the second, and looks at it once.
    async fn linked(
        (path, named_as): (PathBuf, PathBuf),
        time_zone: TimeZoneNow,
        disk: Arc<dyn CardDisk>,
        clock: &dyn MonotonicTime,
    ) -> Self {
        let linked = Self(Arc::new(Link {
            path,
            named_as,
            time_zone,
            disk,
            findings: Mutex::default(),
            look_ended: Notify::new(),
        }));
        linked.look_within_bound(clock).await;
        linked.0.refuse_as_unread_while_a_look_is_under_way();
        linked
    }

    /// Links the file at the path when it holds a card now.
    ///
    /// # Errors
    /// `CardRefused` when the file is no card or was not read in time on the clock.
    pub async fn good_at(
        path: PathBuf,
        time_zone: TimeZoneNow,
        clock: &dyn MonotonicTime,
    ) -> Result<Self, CardRefused> {
        let linked = Self::whatever_stands_at(path, time_zone, clock).await;
        linked.refusal().map_or(Ok(linked), Err)
    }

    /// Begins a look at the file on a thread of its own, or none while one is under way.
    pub(crate) fn begin_look(&self) -> Option<JoinHandle<()>> {
        let look = self.0.look_to_make()?;
        let link = Arc::clone(&self.0);
        Some(spawn_blocking(move || link.take(look.finding())))
    }

    /// Looks at the file unless a look is under way, and waits for its end no longer than a reading may take on the clock.
    pub(crate) async fn look_within_bound(&self, clock: &dyn MonotonicTime) {
        if let Some(look) = self.begin_look() {
            read_in_time(clock, look).await;
        }
    }

    /// Waits until a look has ended since this was last awaited.
    pub(crate) async fn look_ended(&self) {
        self.0.look_ended.notified().await;
    }

    /// The text the file held when it was last a card, none when it never was.
    pub(crate) fn last_good(&self) -> Option<CardText> {
        self.0.findings().last_good.clone()
    }

    /// Why the file as last looked at is no card, none while it is one.
    pub(crate) fn refusal(&self) -> Option<CardRefused> {
        self.0.findings().refusal.clone()
    }
}

impl Link {
    /// What the looks have found, locked for one operation in memory.
    fn findings(&self) -> MutexGuard<'_, Findings> {
        self.findings.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The look to make now, noted as under way, or none while one is.
    fn look_to_make(&self) -> Option<Look> {
        let mut findings = self.findings();
        if findings.is_look_under_way {
            return None;
        }
        findings.is_look_under_way = true;
        Some(Look {
            path: self.path.clone(),
            judged: findings.judged.clone(),
            time_zone: Arc::clone(&self.time_zone),
            disk: Arc::clone(&self.disk),
        })
    }

    /// Takes what the look under way has found and tells that it has ended.
    fn take(&self, finding: Finding) {
        let mut findings = self.findings();
        findings.is_look_under_way = false;
        match finding {
            Finding::Unchanged => {}
            Finding::Read {
                file,
                card: Ok(card),
            } => {
                findings.judged = Some(file);
                findings.last_good = Some(card);
                findings.refusal = None;
            }
            Finding::Read {
                file,
                card: Err(fault),
            } => {
                findings.judged = Some(file);
                findings.refusal = Some(self.refused_for(fault));
            }
            Finding::Unread(fault) => {
                findings.judged = None;
                findings.refusal = Some(self.refused_for(fault));
            }
        }
        drop(findings);
        self.look_ended.notify_one();
    }

    /// Refuses the file as one that was not read in time, unless the look at it has ended.
    fn refuse_as_unread_while_a_look_is_under_way(&self) {
        let mut findings = self.findings();
        if findings.is_look_under_way {
            findings.refusal = Some(self.refused_for(CardFault::Unreadable {
                cause: not_read_in_time(),
            }));
        }
    }

    /// The refusal of this file for the fault.
    fn refused_for(&self, fault: CardFault) -> CardRefused {
        CardRefused {
            path: self.named_as.clone(),
            fault,
        }
    }
}

/// One look at a card's file, which goes to the disk and holds nothing of the member.
struct Look {
    path: PathBuf,
    judged: Option<StandingFile>,
    time_zone: TimeZoneNow,
    disk: Arc<dyn CardDisk>,
}

/// What one look has found.
enum Finding {
    /// The file last judged, as it was then.
    Unchanged,
    Read {
        file: StandingFile,
        card: Result<CardText, CardFault>,
    },
    /// Why no byte was read, which is looked at anew next time whatever has changed.
    Unread(CardFault),
}

impl Look {
    /// Opens the file once and judges what is open, reading it when it is not the one last judged or has changed since.
    fn finding(&self) -> Finding {
        match self.opened() {
            Err(fault) => Finding::Unread(fault),
            Ok((_, file)) if self.judged.as_ref() == Some(&file) => Finding::Unchanged,
            Ok((open_file, file)) => match bytes_of(open_file) {
                Ok(bytes) => Finding::Read {
                    card: self.judged_text(&bytes, &file),
                    file,
                },
                Err(failure) => Finding::Unread(unreadable(&failure)),
            },
        }
    }

    /// The open file the path leads to, with how it stands, or why a card is not read from it, the entry of its name checked to be that very file.
    fn opened(&self) -> Result<(File, StandingFile), CardFault> {
        if !self.path.is_absolute() {
            return Err(CardFault::NotNamedAsACard);
        }
        let resolved = self
            .disk
            .resolve(&self.path)
            .map_err(|failure| unreadable(&failure))?;
        if !is_named_as_a_card(&resolved) {
            return Err(CardFault::NotNamedAsACard);
        }
        let open_file = self
            .disk
            .open(&resolved)
            .map_err(|failure| unreadable(&failure))?;
        let opened = open_file
            .metadata()
            .map_err(|failure| unreadable(&failure))?;
        let entry = self
            .disk
            .entry(&resolved)
            .map_err(|failure| unreadable(&failure))?;
        if !opened.is_file() {
            return Err(unreadable_as(NO_REGULAR_FILE));
        }
        if !entry.is_file() || (entry.dev(), entry.ino()) != (opened.dev(), opened.ino()) {
            return Err(unreadable_as(ANOTHER_FILE_TOOK_ITS_PLACE));
        }
        if opened.len() > MOST_BYTES_READ {
            return Err(too_large_to_read(opened.len()));
        }
        let changed = opened.modified().map_err(|failure| unreadable(&failure))?;
        Ok((
            open_file,
            StandingFile {
                resolved,
                device: opened.dev(),
                inode: opened.ino(),
                size: opened.len(),
                changed,
            },
        ))
    }

    /// The card the bytes of the file make, or why they make none.
    fn judged_text(&self, bytes: &[u8], file: &StandingFile) -> Result<CardText, CardFault> {
        let text = str::from_utf8(bytes).map_err(|_not_utf8| CardFault::NotUtf8)?;
        CardText::of(
            text,
            local_time_text(unix_ms(file.changed), (self.time_zone)()),
        )
    }
}

/// The file a card's path leads to, links followed, as it stood once it was open.
#[derive(Clone, PartialEq, Eq)]
struct StandingFile {
    resolved: PathBuf,
    device: u64,
    inode: u64,
    size: u64,
    changed: SystemTime,
}

/// What the open file holds, no more than is ever read of a card.
fn bytes_of(open_file: File) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    open_file.take(MOST_BYTES_READ).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// The fault of a file of `size` bytes, too large to be read.
fn too_large_to_read(size: u64) -> CardFault {
    CardFault::TooLargeToRead {
        bytes: usize::try_from(size).unwrap_or(usize::MAX),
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
    unreadable_as(&failure.to_string())
}

/// The fault of a file that is not read for the cause.
fn unreadable_as(cause: &str) -> CardFault {
    CardFault::Unreadable {
        cause: cause.to_owned(),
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
    /// The bytes counted on the card's way, those of its first line left out where cutting what follows it would make room, and how many of them are past the room there is.
    TooLong {
        bytes: usize,
        excess: usize,
    },
    /// The size of the file, whose text went unread, so that the room its first line leaves is unknown.
    TooLargeToRead {
        bytes: usize,
    },
    NotNamedAsACard,
}

impl fmt::Display for CardRefused {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let path = path_shown_in_a_refusal(&self.path);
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
            CardFault::TooLargeToRead { bytes } => write!(
                formatter,
                "The card {path} takes {bytes} bytes on its way and there is room for fewer than {OWN_PUBLIC_MAX_BYTES}; shorten it by more than {excess}.",
                excess = bytes.saturating_sub(OWN_PUBLIC_MAX_BYTES)
            ),
            CardFault::NotNamedAsACard => write!(
                formatter,
                "A card's file is given by its whole path and its name ends in {CARD_FILE_NAME_ENDING}; {path} is not."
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
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use jiff::tz::Offset;
    use serde_json::json;

    use super::*;
    use crate::clock::RuntimeClock;
    use crate::public_mapping::tests::{SPEC_OWN_PUBLIC_CAP_BYTES, SPEC_PUBLIC_CAP_BYTES};
    use crate::test_clocks::StandingClock;
    use crate::test_waits::{
        FIFO_WORK_ENDS_WITHIN, FifoWithNoWriter, OrFailTheTest, answered_within,
        ended_on_a_thread_within, found_within,
    };

    /// 2026-12-26T22:39:49 in the zone of the Unix epoch, as a file's time of change.
    pub const CHANGED_AT: Duration = Duration::from_secs(1_798_324_789);
    pub const CHANGED_AT_AS_TOLD_HERE: &str = "2026-12-27T00:39:49+02:00";
    const TEST_ZONE_OFFSET_SECONDS: i32 = 7_200;
    pub const CARD_NAME: &str = "anna.card.md";
    /// A time of joining of this century, in milliseconds since 1970.
    const A_TIME_OF_JOINING_MS: u64 = 1_798_324_789_000;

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

    /// Has the card's file looked at once and waits for the look's end.
    fn look(linked: &LinkedCard) {
        ended(linked.look_within_bound(&RuntimeClock));
    }

    /// The public mapping of the linked card's last good text.
    fn json_of(linked: &LinkedCard) -> Vec<u8> {
        linked.last_good().unwrap().into_mapping().json()
    }

    /// What travels of the card the file holds.
    fn travelling(path: &Path) -> Value {
        let linked = good_card_at(path).unwrap();
        serde_json::from_slice(&json_of(&linked)).unwrap()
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
    fn a_pipe_at_the_path_is_refused_without_waiting_for_its_writer_and_a_good_file_after_it_is_taken()
     {
        let directory = CardDirectory::new("pipe");
        let path = directory.path(CARD_NAME);
        let pipe = FifoWithNoWriter::made("card");
        fs::rename(pipe.path(), &path).unwrap();
        std::os::unix::fs::symlink(&path, pipe.path()).unwrap();
        let looked_at = path.clone();

        let linked = ended_on_a_thread_within(
            "end of the look at a pipe",
            FIFO_WORK_ENDS_WITHIN,
            &pipe,
            async move || {
                LinkedCard::whatever_stands_at(looked_at, test_zone(), &RuntimeClock).await
            },
        );
        assert_eq!(
            linked.refusal().unwrap().to_string(),
            format!(
                "The card {} cannot be read: it is no regular file.",
                path.display()
            )
        );

        std::fs::rename(directory.file("new.card.md", "Anna", CHANGED_AT), &path).unwrap();
        look(&linked);
        assert_eq!(standing(&linked), ("Anna".to_owned(), None));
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

    /// The public facts of a session that shows the largest card, as it sends them.
    pub fn largest_card_as_it_travels() -> Vec<u8> {
        let directory = CardDirectory::new("largest");
        let room = SPEC_OWN_PUBLIC_CAP_BYTES
            .checked_sub(JSON_AROUND_THE_REST.len())
            .unwrap();
        let text = format!("Anna\n{}", text_of_bytes(room, ('語', 3)));
        let path = directory.file(CARD_NAME, text, CHANGED_AT);
        let linked = good_card_at(&path).unwrap();
        travelling_from_a_session(&linked)
    }

    /// The public facts that a session showing the linked card sends, the time it joined among them.
    fn travelling_from_a_session(linked: &LinkedCard) -> Vec<u8> {
        linked
            .last_good()
            .unwrap()
            .into_mapping()
            .json_of_a_session(A_TIME_OF_JOINING_MS)
    }

    #[test]
    fn the_largest_card_leaves_room_for_the_time_of_joining_alone_and_one_byte_more_is_refused() {
        let directory = CardDirectory::new("room");
        let room = SPEC_OWN_PUBLIC_CAP_BYTES - JSON_AROUND_THE_REST.len();

        for filler in FILLERS {
            let largest = text_of_bytes(room, filler);
            let path = directory.file(CARD_NAME, format!("Anna\n{largest}"), CHANGED_AT);
            let linked = good_card_at(&path).unwrap();
            assert_eq!(
                travelling_from_a_session(&linked).len(),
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
        let room = SPEC_OWN_PUBLIC_CAP_BYTES - JSON_AROUND_ONE_LINE.len();
        let at_the_room = directory.file(CARD_NAME, "語".repeat(room / 3), CHANGED_AT);
        assert_eq!(
            travelling(&at_the_room)["description"],
            "語".repeat(room / 3)
        );

        let path = directory.file(CARD_NAME, "a".repeat(room + 5), CHANGED_AT);
        assert_eq!(refusal_of(&path), too_long(&path, room + 5, room, 5));

        let room = SPEC_OWN_PUBLIC_CAP_BYTES - JSON_AROUND_THE_REST.len() + "Anna".len();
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
        let public: Value = serde_json::from_slice(&json_of(linked)).unwrap();
        (
            public[DESCRIPTION_FIELD].as_str().unwrap().to_owned(),
            linked.refusal().map(|refusal| refusal.to_string()),
        )
    }

    #[test]
    fn the_last_good_card_stands_beside_the_refusal_of_a_later_state_until_a_good_one_follows() {
        let directory = CardDirectory::new("last-good");
        let path = directory.file(CARD_NAME, "Anna", CHANGED_AT);
        let linked = good_card_at(&path).unwrap();
        assert_eq!(standing(&linked), ("Anna".to_owned(), None));

        std::fs::rename(&path, directory.path("aside")).unwrap();
        look(&linked);
        assert_eq!(
            standing(&linked),
            ("Anna".to_owned(), Some(refusal_of(&path)))
        );

        directory.file(CARD_NAME, b"\xff", CHANGED_AT + A_SECOND);
        look(&linked);
        assert_eq!(
            standing(&linked),
            ("Anna".to_owned(), Some(refusal_of(&path)))
        );

        directory.file(CARD_NAME, "Anna, back", CHANGED_AT + A_SECOND * 2);
        look(&linked);
        assert_eq!(standing(&linked), ("Anna, back".to_owned(), None));
    }

    #[test]
    fn the_file_is_read_again_when_its_time_its_size_or_the_file_at_the_path_differs_and_not_otherwise()
     {
        let directory = CardDirectory::new("looked-at");
        let path = directory.file(CARD_NAME, "Anna 1", CHANGED_AT);
        let linked = good_card_at(&path).unwrap();
        let first_line_after = |change: &dyn Fn()| {
            change();
            look(&linked);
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
        let linked = ended(LinkedCard::whatever_stands_at(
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
        look(&linked);
        assert_eq!(
            linked.refusal().unwrap().fault,
            CardFault::Unreadable {
                cause: "Permission denied (os error 13)".to_owned()
            }
        );

        set_mode(&card, 0o600);
        look(&linked);
        assert_eq!(standing(&linked), ("Anna".to_owned(), None));
    }

    /// Sets who may read and write the file.
    fn set_mode(path: &Path, mode: u32) {
        std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
    }

    /// The longest a held step of a test's disk waits to be let go, so that a test that fails leaves no thread behind.
    const HELD_AT_MOST: Duration = Duration::from_secs(20);
    /// Longer than a look is held, so that a look never let go fails its test by its own name and not by this wait's.
    const HELD_LOOK_ENDS_WITHIN: Duration = HELD_AT_MOST.saturating_mul(2);

    /// A step of a look on its way to the disk.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Step {
        Resolve,
        Open,
        Entry,
    }

    /// This machine's disk, with something a test does before each step of a look.
    struct DiskOfATest<Before>(Before);

    impl<Before: Fn(Step) + Send + Sync> CardDisk for DiskOfATest<Before> {
        fn resolve(&self, path: &Path) -> io::Result<PathBuf> {
            (self.0)(Step::Resolve);
            DiskOfThisMachine.resolve(path)
        }

        fn open(&self, path: &Path) -> io::Result<File> {
            (self.0)(Step::Open);
            DiskOfThisMachine.open(path)
        }

        fn entry(&self, path: &Path) -> io::Result<Metadata> {
            (self.0)(Step::Entry);
            DiskOfThisMachine.entry(path)
        }
    }

    /// A disk whose looks the test holds at their first step, and counts, failing the test that does not let one go in time.
    pub struct HeldDisk(Arc<HeldLooks>);

    /// What the test that holds the looks shares with them, and whether one of them waited out the bound.
    struct HeldLooks {
        is_held: Mutex<bool>,
        let_go: std::sync::Condvar,
        ran_out: AtomicBool,
        looks_begun: tokio::sync::watch::Sender<usize>,
    }

    impl HeldDisk {
        /// A disk that holds the looks from the first on, or none until it is told to.
        pub fn holding(is_held: bool) -> Self {
            Self(Arc::new(HeldLooks {
                is_held: Mutex::new(is_held),
                let_go: std::sync::Condvar::new(),
                ran_out: AtomicBool::new(false),
                looks_begun: tokio::sync::watch::Sender::new(0),
            }))
        }

        /// The disk as the looks reach it.
        pub fn reached_by_looks(&self) -> Arc<dyn CardDisk> {
            self.0.clone()
        }

        /// Holds every look from now on, or lets each go.
        pub fn hold(&self, is_held: bool) {
            assert!(
                !self.0.ran_out.load(Ordering::SeqCst),
                "no release of the held look within {HELD_AT_MOST:?}"
            );
            *self.0.is_held.lock().unwrap() = is_held;
            self.0.let_go.notify_all();
        }

        /// How many looks have begun.
        pub fn looks_begun(&self) -> usize {
            *self.0.looks_begun.borrow()
        }

        /// Waits until as many looks have begun.
        pub async fn begun(&self, looks: usize) {
            answered_within(
                HELD_AT_MOST,
                &format!("begin of look {looks} at the card"),
                self.0
                    .looks_begun
                    .subscribe()
                    .wait_for(|begun| *begun >= looks),
            )
            .await
            .or_fail_the_test()
            .unwrap();
        }
    }

    impl HeldDisk {
        /// Waits until as many looks have begun and the last of them has ended for the linked card, from when on a change of the file is met by the next look alone.
        pub async fn over(&self, looks: usize, linked: &LinkedCard) {
            self.begun(looks).await;
            found_within(
                HELD_AT_MOST,
                "the end of the look at the card",
                async || (!linked.0.findings().is_look_under_way).then_some(()),
            )
            .await
            .or_fail_the_test();
        }
    }

    impl Drop for HeldDisk {
        fn drop(&mut self) {
            if std::thread::panicking() {
                return;
            }
            let is_still_held = *self.0.is_held.lock().unwrap();
            self.hold(false);
            assert!(
                !is_still_held,
                "no release of the held look before the end of its test"
            );
        }
    }

    impl HeldLooks {
        /// Waits on this thread until no look is held, and notes it when the bound runs out first.
        fn wait_until_let_go(&self) {
            let (is_held, waited) = self
                .let_go
                .wait_timeout_while(self.is_held.lock().unwrap(), HELD_AT_MOST, |held| *held)
                .unwrap();
            drop(is_held);
            if waited.timed_out() {
                self.ran_out.store(true, Ordering::SeqCst);
            }
        }
    }

    impl CardDisk for HeldLooks {
        fn resolve(&self, path: &Path) -> io::Result<PathBuf> {
            self.looks_begun
                .send_modify(|begun| *begun = begun.saturating_add(1));
            self.wait_until_let_go();
            DiskOfThisMachine.resolve(path)
        }

        fn open(&self, path: &Path) -> io::Result<File> {
            DiskOfThisMachine.open(path)
        }

        fn entry(&self, path: &Path) -> io::Result<Metadata> {
            DiskOfThisMachine.entry(path)
        }
    }

    /// The card at the path as a look finds it on a disk before each of whose steps the test acts.
    fn linked_while(path: &Path, before: impl Fn(Step) + Send + Sync + 'static) -> LinkedCard {
        ended(LinkedCard::whatever_the_disk_holds_at(
            path.to_owned(),
            test_zone(),
            Arc::new(DiskOfATest(before)),
            &RuntimeClock,
        ))
    }

    #[test]
    fn a_path_that_turns_to_another_file_while_it_is_looked_at_shows_nothing_of_that_file() {
        for turns_back in [false, true] {
            let directory = CardDirectory::new(&format!("turns-{turns_back}"));
            let secret = directory.file(".env", "KEY=1", CHANGED_AT);
            let path = directory.file(CARD_NAME, "Anna", CHANGED_AT);
            let link = directory.path("link");
            std::os::unix::fs::symlink(&secret, &link).unwrap();
            let aside = directory.path("aside");
            let turned = path.clone();

            let linked = linked_while(&path, move |step| match step {
                Step::Open => {
                    std::fs::rename(&turned, &aside).unwrap();
                    std::fs::rename(&link, &turned).unwrap();
                }
                Step::Entry if turns_back => std::fs::rename(&aside, &turned).unwrap(),
                Step::Resolve | Step::Entry => {}
            });

            assert_eq!(linked.last_good(), None, "turns back: {turns_back}");
            assert_eq!(
                linked.refusal().unwrap().to_string(),
                format!(
                    "The card {} cannot be read: another file took its place while it was read.",
                    path.display()
                )
            );
        }
    }

    #[test]
    fn a_card_moved_into_place_while_it_is_looked_at_goes_out_with_its_own_time() {
        let directory = CardDirectory::new("moved-in");
        let path = directory.file(CARD_NAME, "Anna", Duration::ZERO);
        let new = directory.file("new.card.md", "Anna, moved", CHANGED_AT);
        let place = path.clone();

        let linked = linked_while(&path, move |step| {
            if step == Step::Open {
                std::fs::rename(&new, &place).unwrap();
            }
        });

        let shown: Value = serde_json::from_slice(&json_of(&linked)).unwrap();
        assert_eq!(
            shown,
            json!({"description": "Anna, moved", "written": CHANGED_AT_AS_TOLD_HERE})
        );
    }

    #[test]
    fn a_file_above_one_mebibyte_is_refused_by_its_size_and_not_read() {
        const SPEC_MOST_BYTES_READ: usize = 1_048_576;
        const BYTES_OF_A_ZERO_IN_JSON: usize = 6;
        let directory = CardDirectory::new("large");
        let path = directory.file(CARD_NAME, "", CHANGED_AT);
        let zeros = |bytes: usize| {
            File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_len(u64::try_from(bytes).unwrap())
                .unwrap();
        };

        zeros(SPEC_MOST_BYTES_READ);
        let read = SPEC_MOST_BYTES_READ * BYTES_OF_A_ZERO_IN_JSON;
        let room = SPEC_OWN_PUBLIC_CAP_BYTES - JSON_AROUND_ONE_LINE.len();
        assert_eq!(refusal_of(&path), too_long(&path, read, room, read - room));

        zeros(SPEC_MOST_BYTES_READ + 1);
        let size = SPEC_MOST_BYTES_READ + 1;
        let past_the_cap = size - SPEC_OWN_PUBLIC_CAP_BYTES;
        assert_eq!(
            refusal_of(&path),
            format!(
                "The card {} takes {size} bytes on its way and there is room for fewer than {SPEC_OWN_PUBLIC_CAP_BYTES}; shorten it by more than {past_the_cap}.",
                path.display()
            )
        );
    }

    #[tokio::test]
    async fn a_first_look_that_has_not_ended_after_5_seconds_refuses_the_file_until_it_ends() {
        const SPEC_LOOK_ENDS_WITHIN: Duration = Duration::from_secs(5);
        let directory = CardDirectory::new("held-first");
        let path = directory.file(CARD_NAME, "Anna", CHANGED_AT);
        let disk = HeldDisk::holding(true);
        let clock = StandingClock::standing_an_hour_ahead();

        let (linked, ()) = tokio::join!(
            LinkedCard::whatever_the_disk_holds_at(
                path.clone(),
                test_zone(),
                disk.reached_by_looks(),
                &clock
            ),
            clock.moved_by_the_span_a_waiter_waits("the first look", SPEC_LOOK_ENDS_WITHIN),
        );
        assert_eq!(
            linked.refusal().unwrap().to_string(),
            format!(
                "The card {} cannot be read: it was not read within 5 seconds.",
                path.display()
            )
        );

        disk.hold(false);
        answered_within(
            HELD_LOOK_ENDS_WITHIN,
            "end of the late look",
            linked.look_ended(),
        )
        .await
        .or_fail_the_test();
        assert_eq!(standing(&linked), ("Anna".to_owned(), None));
    }
}
