use std::fmt::{self, Display};
use std::fs::File;
use std::net::SocketAddr;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::mcp_server::NAME_KEY;
use crate::scratch_machine::ScratchMachine;
use crate::scratch_machine::bounded_command::SIGNAL_COMMAND;
use crate::scratch_machine::owned_process::OwnedProcess;

/// The column separator of the lines `tail` and `show-peers` print (spec 3.13).
pub const COLUMN_SEPARATOR: char = '\t';
/// The key of what is told of a peer saying whether its inbox socket has a client (spec/five-tools.md decision 9).
pub const ATTACHED_KEY: &str = "attached";
/// The key of what is told of a peer holding its public mapping (spec/five-tools.md decision 9).
const PUBLIC_KEY: &str = "public";
/// The kind word that opens a presence line of `tail` (spec 3.13).
pub const PRESENCE_LINE_KIND: &str = "presence";
/// The column of a presence line holding its card, after the kind and `v` (spec 3.7 order).
pub const PRESENCE_CARD_COLUMN: usize = 2;
/// The column of a presence line holding its `addr` as JSON (spec 3.7 order).
pub const PRESENCE_ADDR_COLUMN: usize = 6;
/// The column of a presence line holding its seq.
pub const PRESENCE_SEQ_COLUMN: usize = 7;
/// The kind word that opens an infrastructure line of `tail` (spec 3.13).
pub const INFRASTRUCTURE_KIND: &str = "infrastructure";
/// The column of an infrastructure line holding the host's node id.
pub const RECORD_HOST_COLUMN: usize = 2;
/// The column of an infrastructure line holding its `relay`, after the kind, `v` and `host` (spec 3.7 order).
pub const HOST_RELAY_COLUMN: usize = 3;
/// The column of an infrastructure line holding the record's ts.
pub const RECORD_TS_COLUMN: usize = 5;
/// How long `tail` may take to print its first payload, a host record every 5 seconds once joined (spec 3.14).
const FIRST_LINE_WAIT: Duration = Duration::from_secs(60);
/// How long an interrupted `tail` may take to exit: the observer's router shutdown bound of 5000 ms doubled; chosen, not measured.
const INTERRUPTED_EXITS_WITHIN: Duration = Duration::from_secs(10);
/// The `kill` flag of SIGINT, the signal that ends an observer command.
const INTERRUPT_SIGNAL_FLAG: &str = "-INT";
/// The columns of a presence line of `tail` (spec 3.13).
const PRESENCE_COLUMN_COUNT: usize = 10;
/// The text of the wire version every payload prints (spec 3.7).
const WIRE_VERSION_TEXT: &str = "1";
/// The characters of a key printed as lowercase hexadecimal (32 bytes).
const KEY_HEX_LENGTH: usize = 64;
/// The characters of a mac printed as lowercase hexadecimal (32 bytes, spec 3.4).
const MAC_HEX_LENGTH: usize = 64;
/// The characters of a signature printed as lowercase hexadecimal (64 bytes).
const SIGNATURE_HEX_LENGTH: usize = 128;
/// The name of the column of a presence line holding the wire version.
const VERSION_NAME: &str = "v";
/// The name of the column of a presence line holding the card.
const CARD_NAME: &str = "card";
/// The name of the column of a presence line holding the attached flag.
const ATTACHED_NAME: &str = "attached";
/// The name of the column of a presence line holding the address.
const ADDR_NAME: &str = "addr";
/// The name of the column of a presence line holding the seq.
const SEQ_NAME: &str = "seq";
/// The name of the column of a presence line holding the mac.
const MAC_NAME: &str = "mac";
/// The name of the column of a presence line holding the signature.
const SIGNATURE_NAME: &str = "sig";
/// How a failed end of a `tail` process is marked beside what its machine keeps.
const TAIL_LABEL: &str = "tail";

/// The columns of a `tail` line that opens with the kind word, none for a line of another kind.
pub fn columns_of_kind<'line>(line: &'line str, kind: &str) -> Option<Vec<&'line str>> {
    let columns: Vec<&str> = line.split(COLUMN_SEPARATOR).collect();
    (columns.first() == Some(&kind)).then_some(columns)
}

/// The columns of a `tail` line when it is a presence of the card, none for any other line.
pub fn columns_of_presence_of<'line>(line: &'line str, card: &str) -> Option<Vec<&'line str>> {
    columns_of_kind(line, PRESENCE_LINE_KIND)
        .filter(|columns| columns.get(PRESENCE_CARD_COLUMN) == Some(&card))
}

/// The `addr` of a Presence as a presence line of `tail` prints it (spec 3.7).
#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct PrintedAddr {
    pub relays: Vec<String>,
    pub direct: Vec<SocketAddr>,
}

/// Every column of a presence line of `tail`, the mac and the signature checked for their shape alone (spec 3.7 order).
#[derive(Debug, PartialEq, Eq)]
pub struct PrintedPresence {
    pub card: String,
    pub handle: String,
    pub public: String,
    pub attached: bool,
    pub addr: PrintedAddr,
    pub seq: u64,
}

/// The line `tail` prints for the presence, the mac and the signature given, one column to each field in the order of spec 3.7.
pub fn presence_line_of(presence: &PrintedPresence, mac: &str, signature: &str) -> String {
    [
        PRESENCE_LINE_KIND,
        WIRE_VERSION_TEXT,
        &presence.card,
        &presence.handle,
        &presence.public,
        &presence.attached.to_string(),
        &serde_json::to_string(&presence.addr).unwrap(),
        &presence.seq.to_string(),
        mac,
        signature,
    ]
    .join(&COLUMN_SEPARATOR.to_string())
}

/// Why a line is no presence line of `tail`: the column at fault, what it holds and why.
#[derive(Debug, PartialEq, Eq)]
pub enum PresenceLineRefusal {
    /// The line does not open with the presence kind.
    NotPresenceKind { line: String },
    /// The line does not have the ten columns of spec 3.13.
    WrongColumnCount { columns: usize, line: String },
    /// The column holds what a presence line never prints there.
    ColumnNotAsPrinted { column: &'static str, text: String },
    /// The column holds text that does not parse as what the column prints.
    ColumnUnparsed {
        column: &'static str,
        text: String,
        failure: String,
    },
}

impl fmt::Display for PresenceLineRefusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotPresenceKind { line } => {
                write!(
                    formatter,
                    "the kind column is not {PRESENCE_LINE_KIND}: {line}"
                )
            }
            Self::WrongColumnCount { columns, line } => write!(
                formatter,
                "a presence line has {PRESENCE_COLUMN_COUNT} columns, this one has {columns}: {line}"
            ),
            Self::ColumnNotAsPrinted { column, text } => write!(
                formatter,
                "the {column} column holds {text:?}, which is not what a presence line prints there"
            ),
            Self::ColumnUnparsed {
                column,
                text,
                failure,
            } => write!(formatter, "the {column} column holds {text:?}: {failure}"),
        }
    }
}

/// The presence a `tail` line prints, refused with the column at fault unless the line has exactly the ten columns of spec 3.13 and each holds what its name says.
///
/// # Errors
///
/// Returns the [`PresenceLineRefusal`] naming the column at fault.
pub fn printed_presence(line: &str) -> Result<PrintedPresence, PresenceLineRefusal> {
    let columns = columns_of_kind(line, PRESENCE_LINE_KIND).ok_or_else(|| {
        PresenceLineRefusal::NotPresenceKind {
            line: line.to_owned(),
        }
    })?;
    let [
        _kind,
        version,
        card,
        handle,
        public,
        attached,
        addr,
        seq,
        mac,
        signature,
    ] = columns[..]
    else {
        return Err(PresenceLineRefusal::WrongColumnCount {
            columns: columns.len(),
            line: line.to_owned(),
        });
    };
    require_column(VERSION_NAME, version == WIRE_VERSION_TEXT, version)?;
    lowercase_hex_column(CARD_NAME, card, KEY_HEX_LENGTH)?;
    lowercase_hex_column(MAC_NAME, mac, MAC_HEX_LENGTH)?;
    lowercase_hex_column(SIGNATURE_NAME, signature, SIGNATURE_HEX_LENGTH)?;
    Ok(PrintedPresence {
        card: card.to_owned(),
        handle: handle.to_owned(),
        public: public.to_owned(),
        attached: parsed_column(ATTACHED_NAME, attached, attached.parse())?,
        addr: parsed_column(ADDR_NAME, addr, serde_json::from_str(addr))?,
        seq: parsed_column(SEQ_NAME, seq, seq.parse())?,
    })
}

/// The parsed column, the refusal naming the column, what it holds and why it does not parse when it does not.
fn parsed_column<Parsed, Failure: Display>(
    name: &'static str,
    text: &str,
    parsed: Result<Parsed, Failure>,
) -> Result<Parsed, PresenceLineRefusal> {
    parsed.map_err(|failure| PresenceLineRefusal::ColumnUnparsed {
        column: name,
        text: text.to_owned(),
        failure: failure.to_string(),
    })
}

/// Whether the column holds what the check says, the refusal naming the column when it does not.
fn require_column(name: &'static str, holds: bool, text: &str) -> Result<(), PresenceLineRefusal> {
    holds
        .then_some(())
        .ok_or_else(|| PresenceLineRefusal::ColumnNotAsPrinted {
            column: name,
            text: text.to_owned(),
        })
}

/// Whether the column holds exactly that many lowercase hexadecimal characters, the refusal naming the column when it does not.
fn lowercase_hex_column(
    name: &'static str,
    text: &str,
    length: usize,
) -> Result<(), PresenceLineRefusal> {
    let hexadecimal = text
        .bytes()
        .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
    require_column(name, hexadecimal && text.len() == length, text)
}

/// The relay URLs a printed `addr` column lists, none when it is no printed `addr`.
pub fn announced_relays(addr_column: &str) -> Option<Vec<String>> {
    serde_json::from_str::<PrintedAddr>(addr_column)
        .ok()
        .map(|addr| addr.relays)
}

/// The status `show-peers` prints of a peer whose Presence arrived (spec 3.1).
const ONLINE: &str = "online";

/// The line `show-peers` prints for a peer the peers tool tells is here: handle, status, attached and public, tab-separated (spec 3.13).
pub fn online_peer_line_of(told: &Value) -> String {
    [
        told[NAME_KEY].as_str().unwrap().to_owned(),
        ONLINE.to_owned(),
        told[ATTACHED_KEY].as_bool().unwrap().to_string(),
        told[PUBLIC_KEY].to_string(),
    ]
    .join(&COLUMN_SEPARATOR.to_string())
}

/// Whether the lines `show-peers` printed are exactly the lines the scene fixes, in any order, a missing line and a second line both refused.
pub fn peer_lines_fault(printed: &str, expected: &[String]) -> Result<(), String> {
    let mut printed_lines: Vec<&str> = printed.lines().collect();
    let mut expected_lines: Vec<&str> = expected.iter().map(String::as_str).collect();
    printed_lines.sort_unstable();
    expected_lines.sort_unstable();
    if printed_lines == expected_lines {
        Ok(())
    } else {
        Err(format!(
            "show-peers printed {printed_lines:?} where the scene fixes exactly {expected_lines:?}"
        ))
    }
}

/// A running `estafette tail`, its payload lines read as they arrive, each with the instant it arrived.
pub struct Tail {
    process: OwnedProcess,
    lines: Receiver<(Instant, String)>,
}

impl Tail {
    /// Starts the command, a `tail` of the network, on the observer's machine, its standard error discarded, owning it before anything can fail so a failure ends it, and waits for its first payload line, the sign it has joined the topic, leaving that line to be read.
    #[track_caller]
    pub fn start(observer: &ScratchMachine, command: Command) -> Self {
        Self::started(observer, command, Stdio::null())
    }

    /// Starts the command as `start` does, its standard error written to the file for the test to read once the command ended.
    #[track_caller]
    pub fn start_recording_standard_error(
        observer: &ScratchMachine,
        command: Command,
        standard_error: File,
    ) -> Self {
        Self::started(observer, command, Stdio::from(standard_error))
    }

    /// Starts the command with its standard error as given, owning it before anything can fail, and waits for its first payload line.
    #[track_caller]
    fn started(observer: &ScratchMachine, mut command: Command, standard_error: Stdio) -> Self {
        let (process, lines) = observer.start_printing_lines(
            command.stdin(Stdio::null()).stderr(standard_error),
            TAIL_LABEL,
            FIRST_LINE_WAIT,
        );
        Self { process, lines }
    }

    /// Sends the command SIGINT and returns its exit status, requiring it to exit within the bound and naming the signal and the bound when it does not.
    #[track_caller]
    pub fn interrupted_exit(mut self) -> ExitStatus {
        self.process
            .child_mut()
            .asked_to_end_by(|process_id, _input| {
                let sent = Command::new(SIGNAL_COMMAND)
                    .args([INTERRUPT_SIGNAL_FLAG, &process_id.to_string()])
                    .status()
                    .unwrap();
                assert!(
                    sent.success(),
                    "{SIGNAL_COMMAND} {INTERRUPT_SIGNAL_FLAG} {process_id}: {sent}"
                );
            });
        self.process
            .reaped_within(INTERRUPTED_EXITS_WITHIN)
            .unwrap()
            .unwrap_or_else(|| {
                panic!("tail did not exit within {INTERRUPTED_EXITS_WITHIN:?} of SIGINT")
            })
    }

    /// The next line printed with the instant it arrived, none when no line arrives before the deadline.
    fn next_line_before(&self, deadline: Instant) -> Option<(Instant, String)> {
        self.lines
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .ok()
    }

    /// Every line printed until the first that meets the condition, that one included, requiring it within the wait and naming what was awaited when it does not come.
    #[track_caller]
    pub fn lines_until(
        &self,
        awaited: &str,
        within: Duration,
        condition: impl Fn(&str) -> bool,
    ) -> Vec<String> {
        let deadline = Instant::now().checked_add(within).unwrap();
        let mut printed = Vec::new();
        loop {
            let Some((_arrived, line)) = self.next_line_before(deadline) else {
                panic!("no {awaited} within {within:?}; printed: {printed:?}")
            };
            let wanted = condition(&line);
            printed.push(line);
            if wanted {
                return printed;
            }
        }
    }

    /// Every line printed so far and not yet read, waiting for nothing.
    pub fn lines_printed_so_far(&self) -> Vec<String> {
        self.lines.try_iter().map(|(_arrived, line)| line).collect()
    }

    /// The first line printed at or after the instant that meets the condition, with how long after the instant it arrived, requiring it within the wait and naming what was awaited when it does not come.
    #[track_caller]
    pub fn first_line_after(
        &self,
        awaited: &str,
        since: Instant,
        within: Duration,
        condition: impl Fn(&str) -> bool,
    ) -> (String, Duration) {
        let deadline = since.checked_add(within).unwrap();
        let mut printed_since = Vec::new();
        loop {
            let Some((arrived, line)) = self.next_line_before(deadline) else {
                panic!(
                    "no {awaited} within {within:?} of the instant; printed since: {printed_since:#?}"
                )
            };
            if arrived < since {
                continue;
            }
            if condition(&line) {
                return (line, arrived.duration_since(since));
            }
            printed_since.push(line);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        COLUMN_SEPARATOR, INFRASTRUCTURE_KIND, PRESENCE_LINE_KIND, PresenceLineRefusal,
        PrintedAddr, PrintedPresence, announced_relays, columns_of_kind, columns_of_presence_of,
        online_peer_line_of, peer_lines_fault, presence_line_of, printed_presence,
    };

    const AMY_LINE: &str = "amy\tonline\tfalse\t{}";
    const BOB_LINE: &str = "bob\tunreachable\ttrue\t{\"description\":\"b\"}";

    fn scene_lines() -> Vec<String> {
        vec![AMY_LINE.to_owned(), BOB_LINE.to_owned()]
    }

    const CARD: &str = "abababababababababababababababababababababababababababababababab";
    const MAC: &str = "cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd";
    const SIGNATURE: &str = "efefefefefefefefefefefefefefefefefefefefefefefefefefefefefefefef\
                             fefefefefefefefefefefefefefefefefefefefefefefefefefefefefefefefe";
    const RELAY: &str = "https://relay.example/";
    const DIRECT_ADDRESS: &str = "192.0.2.7:4000";
    const PUBLIC: &str = r#"{"description":"a"}"#;
    const HANDLE: &str = "amy";
    const SEQ: u64 = 7;
    const NAMES: [&str; 10] = [
        "kind", "v", "card", "handle", "public", "attached", "addr", "seq", "mac", "sig",
    ];

    fn sample_presence() -> PrintedPresence {
        PrintedPresence {
            card: CARD.to_owned(),
            handle: HANDLE.to_owned(),
            public: PUBLIC.to_owned(),
            attached: true,
            addr: PrintedAddr {
                relays: vec![RELAY.to_owned()],
                direct: vec![DIRECT_ADDRESS.parse().unwrap()],
            },
            seq: SEQ,
        }
    }

    fn presence_columns() -> Vec<String> {
        presence_line_of(&sample_presence(), MAC, SIGNATURE)
            .split(COLUMN_SEPARATOR)
            .map(str::to_owned)
            .collect()
    }

    fn presence_line_with(column: usize, text: &str) -> String {
        let mut columns = presence_columns();
        columns[column] = text.to_owned();
        columns.join("\t")
    }

    fn refusal_of_column(column: usize, text: &str) -> PresenceLineRefusal {
        printed_presence(&presence_line_with(column, text)).unwrap_err()
    }

    fn column_refused(refusal: &PresenceLineRefusal) -> Option<&'static str> {
        match refusal {
            PresenceLineRefusal::ColumnNotAsPrinted { column, .. }
            | PresenceLineRefusal::ColumnUnparsed { column, .. } => Some(column),
            PresenceLineRefusal::NotPresenceKind { .. }
            | PresenceLineRefusal::WrongColumnCount { .. } => None,
        }
    }

    /// Proves a fixture of spec 3.13.
    #[test]
    fn lab_support_a_presence_line_with_all_ten_columns_yields_what_each_holds() {
        let line = presence_columns().join("\t");

        assert_eq!(printed_presence(&line), Ok(sample_presence()));
    }

    /// Proves a fixture of spec 3.13.
    #[test]
    fn lab_support_a_presence_line_missing_a_column_or_holding_one_more_is_refused() {
        let mut columns = presence_columns();
        let extra = format!("{}\textra", columns.join("\t"));
        columns.pop();

        assert_eq!(
            printed_presence(&columns.join("\t")),
            Err(PresenceLineRefusal::WrongColumnCount {
                columns: NAMES.len() - 1,
                line: columns.join("\t"),
            })
        );
        assert_eq!(
            printed_presence(&extra),
            Err(PresenceLineRefusal::WrongColumnCount {
                columns: NAMES.len() + 1,
                line: extra,
            })
        );
    }

    /// Proves a fixture of spec 3.13.
    #[test]
    fn lab_support_a_line_of_another_kind_is_no_presence_line() {
        assert_eq!(
            refusal_of_column(0, INFRASTRUCTURE_KIND),
            PresenceLineRefusal::NotPresenceKind {
                line: presence_line_with(0, INFRASTRUCTURE_KIND),
            }
        );
    }

    /// Proves a fixture of spec 3.13.
    #[test]
    fn lab_support_a_presence_line_names_each_column_it_is_refused_on() {
        let refused: [(usize, String); 10] = [
            (1, "2".to_owned()),
            (2, CARD.to_uppercase()),
            (2, CARD.get(1..).unwrap().to_owned()),
            (5, "yes".to_owned()),
            (6, "not json".to_owned()),
            (7, "-1".to_owned()),
            (8, MAC.to_uppercase()),
            (8, MAC.get(1..).unwrap().to_owned()),
            (9, SIGNATURE.to_uppercase()),
            (9, SIGNATURE.get(1..).unwrap().to_owned()),
        ];

        for (column, text) in refused {
            assert_eq!(
                column_refused(&refusal_of_column(column, &text)),
                Some(NAMES[column]),
                "column {column} holding {text:?}"
            );
        }
    }

    /// Proves a fixture of spec 3.13.
    #[test]
    fn lab_support_the_line_of_an_online_peer_has_its_handle_status_attached_and_public_in_order() {
        let listed = serde_json::json!({
            "name": "amy",
            "status": "here",
            "attached": true,
            "public": { "description": "d" }
        });

        assert_eq!(
            online_peer_line_of(&listed),
            "amy\tonline\ttrue\t{\"description\":\"d\"}"
        );
    }

    /// Proves a fixture of spec 3.13.
    #[test]
    fn lab_support_the_line_of_an_unattached_peer_with_an_empty_public_says_false_and_an_empty_mapping()
     {
        let listed = serde_json::json!({
            "name": "bob",
            "status": "here",
            "attached": false,
            "public": {}
        });

        assert_eq!(online_peer_line_of(&listed), "bob\tonline\tfalse\t{}");
    }

    /// Proves a fixture of spec 3.13.
    #[test]
    fn lab_support_peer_lines_that_are_the_scenes_lines_in_any_order_have_no_fault() {
        let printed = format!("{BOB_LINE}\n{AMY_LINE}\n");

        assert_eq!(peer_lines_fault(&printed, &scene_lines()), Ok(()));
    }

    /// Proves a fixture of spec 3.13.
    #[test]
    fn lab_support_a_missing_peer_line_is_a_fault() {
        let printed = format!("{AMY_LINE}\n");

        assert!(peer_lines_fault(&printed, &scene_lines()).is_err());
    }

    /// Proves a fixture of spec 3.13.
    #[test]
    fn lab_support_a_second_peer_line_is_a_fault() {
        let printed = format!("{AMY_LINE}\n{BOB_LINE}\ncat\tonline\tfalse\t{{}}\n");

        assert!(peer_lines_fault(&printed, &scene_lines()).is_err());
    }

    /// Proves a fixture of spec 3.13.
    #[test]
    fn lab_support_a_repeated_peer_line_is_a_fault() {
        let printed = format!("{AMY_LINE}\n{BOB_LINE}\n{AMY_LINE}\n");

        assert!(peer_lines_fault(&printed, &scene_lines()).is_err());
    }

    /// Proves a fixture of spec 3.13.
    #[test]
    fn lab_support_an_altered_peer_line_is_a_fault() {
        let printed = format!("{AMY_LINE}\n{}\n", BOB_LINE.replace("true", "false"));

        assert!(peer_lines_fault(&printed, &scene_lines()).is_err());
    }

    /// Proves a fixture of spec 3.13.
    #[test]
    fn lab_support_a_line_opening_with_the_kind_word_yields_its_columns_in_order() {
        let line = format!("{PRESENCE_LINE_KIND}\t1\tcard\thandle");

        assert_eq!(
            columns_of_kind(&line, PRESENCE_LINE_KIND),
            Some(vec![PRESENCE_LINE_KIND, "1", "card", "handle"])
        );
    }

    /// Proves a fixture of spec 3.13.
    #[test]
    fn lab_support_a_line_opening_with_another_kind_word_yields_no_columns() {
        let line = format!("{INFRASTRUCTURE_KIND}\t1\thost");

        assert_eq!(columns_of_kind(&line, PRESENCE_LINE_KIND), None);
    }

    /// Proves a fixture of spec 3.13.
    #[test]
    fn lab_support_a_presence_line_of_the_card_yields_its_columns_and_that_of_another_card_none() {
        let line = format!("{PRESENCE_LINE_KIND}\t1\tcard\thandle");

        assert_eq!(
            columns_of_presence_of(&line, "card"),
            Some(vec![PRESENCE_LINE_KIND, "1", "card", "handle"])
        );
        assert_eq!(columns_of_presence_of(&line, "other"), None);
        assert_eq!(
            columns_of_presence_of(&format!("{INFRASTRUCTURE_KIND}\t1\tcard"), "card"),
            None
        );
    }

    /// How many seeded cases each property below runs, case numbers from zero.
    const GENERATED_CASES: usize = 200;
    /// The exclusive bound of the columns after the kind and of the relays a generated line holds.
    const MOST_GENERATED_PARTS: usize = 7;

    /// Proves a fixture of spec 3.13.
    #[test]
    fn lab_support_every_line_opening_with_the_kind_word_yields_each_column_in_order_and_no_other_line_does()
     {
        for case in 0..GENERATED_CASES {
            let later_columns: Vec<String> = (0..case % MOST_GENERATED_PARTS)
                .map(|place| format!("column-{case}-{place}"))
                .collect();
            let joined = |first: &str| {
                std::iter::once(first.to_owned())
                    .chain(later_columns.iter().cloned())
                    .collect::<Vec<_>>()
                    .join(&COLUMN_SEPARATOR.to_string())
            };
            let mut expected = vec![PRESENCE_LINE_KIND];
            expected.extend(later_columns.iter().map(String::as_str));

            assert_eq!(
                columns_of_kind(&joined(PRESENCE_LINE_KIND), PRESENCE_LINE_KIND),
                Some(expected),
                "case {case}"
            );
            assert_eq!(
                columns_of_kind(&joined(INFRASTRUCTURE_KIND), PRESENCE_LINE_KIND),
                None,
                "case {case}"
            );
            assert_eq!(
                columns_of_kind(
                    &joined(&format!("{PRESENCE_LINE_KIND}-more")),
                    PRESENCE_LINE_KIND
                ),
                None,
                "case {case}"
            );
        }
    }

    /// Proves a fixture of spec 3.7.
    #[test]
    fn lab_support_every_printed_addr_yields_its_relays_in_order() {
        for case in 0..GENERATED_CASES {
            let relays: Vec<String> = (0..case % MOST_GENERATED_PARTS)
                .map(|place| format!("https://relay-{case}-{place}.example/"))
                .collect();
            let addr = serde_json::to_string(&PrintedAddr {
                relays: relays.clone(),
                direct: Vec::new(),
            })
            .unwrap();

            assert_eq!(announced_relays(&addr), Some(relays), "case {case}");
        }
    }

    /// Proves a fixture of spec 3.7.
    #[test]
    fn lab_support_a_printed_addr_listing_relays_yields_them_in_order() {
        let addr = r#"{"relays":["https://first.example/","https://second.example/"],"direct":[]}"#;

        assert_eq!(
            announced_relays(addr),
            Some(vec![
                "https://first.example/".to_owned(),
                "https://second.example/".to_owned()
            ])
        );
    }

    /// Proves a fixture of spec 3.7.
    #[test]
    fn lab_support_a_printed_addr_whose_relays_are_not_all_strings_yields_none() {
        let addr = r#"{"relays":["https://first.example/",7],"direct":[]}"#;

        assert_eq!(announced_relays(addr), None);
    }

    /// Proves a fixture of spec 3.7.
    #[test]
    fn lab_support_a_printed_addr_without_direct_addresses_yields_none() {
        let addr = r#"{"relays":["https://first.example/"]}"#;

        assert_eq!(announced_relays(addr), None);
    }

    /// Proves a fixture of spec 3.7.
    #[test]
    fn lab_support_a_printed_addr_whose_direct_entry_is_no_socket_address_yields_none() {
        let addr = r#"{"relays":["https://first.example/"],"direct":["not a socket address"]}"#;

        assert_eq!(announced_relays(addr), None);
    }

    /// Proves a fixture of spec 3.7.
    #[test]
    fn lab_support_a_printed_addr_without_relays_or_without_json_yields_none() {
        assert_eq!(announced_relays(r#"{"direct":[]}"#), None);
        assert_eq!(announced_relays("not json"), None);
    }
}
