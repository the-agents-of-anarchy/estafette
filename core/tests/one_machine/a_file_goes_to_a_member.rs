//! Tests of spec/a-file-goes-to-a-member.md through the tools of two members of one machine, each a program of its own.

use std::fs::{self, File, Permissions};
use std::io::Read;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use data_encoding::{BASE64, HEXLOWER};
use estafette::crypto::{MAC_LEN, NetworkKeys};
use estafette::payload::{open_request, open_response, seal_request};
use estafette::wire::{self, MessageAck, Request, Response, SentFile, Version, WIRE_LIMIT_BYTES};
use estafette_trace_reader::TraceLine;
use iroh::SecretKey;
use iroh::endpoint::Connection;
use iroh::protocol::{AcceptError, ProtocolHandler};
use serde_json::{Value, json};

use crate::events_lines::{
    ACKNOWLEDGED_OUTCOME, KIND_FIELD, MESSAGE_FIELD, MESSAGE_KIND, OUTCOME_FIELD, PEER_FIELD,
    REQUEST_SENT_EVENT, short_id_of_node, short_id_text,
};
use crate::inbox_client::{FRAME_WAIT, InboxClient};
use crate::local_network::{AMY, BOB, CAROL, LocalNetwork, MetPair};
use crate::mcp_server::PRESENCE_WAIT;
use crate::member::{Member, loopback_address_of};
use crate::message_body::BODY;
use crate::payload_placeholders::{UNSET_MAC, wall_clock_ms};
use crate::payloads::presence_signed_by;
use crate::scratch_machine::KeptFilesPolicy;
use crate::scripted_node::ScriptedNode;

/// The tool a member sends a file with (point 3).
const SEND_FILE_TOOL: &str = "send_file";
/// Where the bytes of a file that nobody can guess come from.
const RANDOM_SOURCE: &str = "/dev/urandom";
/// The directory of the runtime directory that holds the files that arrived (point 6).
const RECEIVED_FILES_DIRECTORY: &str = "files";
/// The bits of a mode that are permissions.
const PERMISSION_BITS: u32 = 0o777;
/// The mode of a file that arrived (point 6).
const SPEC_FILE_MODE: u32 = 0o600;
/// The mode of each directory that holds one (point 6).
const SPEC_DIRECTORY_MODE: u32 = 0o700;
/// The mode of the file that a member sends, open to everybody and to be run.
const SENDERS_FILE_MODE: u32 = 0o755;
/// The mode of a directory in which its own user makes no entry.
const CLOSED_TO_WRITING: u32 = 0o500;
/// A few bytes, as a token or a note holds.
const SMALL_FILE_BYTES: u64 = 4096;
/// The event a member records when a client connects to its inbox socket.
const CLIENT_CONNECTED_EVENT: &str = "inbox.client_connected";
/// How long an inbox socket may take to record a client that connected: chosen, not measured.
const CLIENT_CONNECTED_WITHIN: Duration = Duration::from_secs(10);

/// Two members that have met, the network they are in, and the host they met through.
struct Met {
    pair: MetPair,
    network: LocalNetwork,
    host: ScriptedNode,
}

/// Two members met in a network named for the test, a client reading the inbox socket of the second.
fn met_with_an_inbox_client(test_tag: &str) -> (Met, InboxClient) {
    met_in(LocalNetwork::create(
        test_tag,
        &KeptFilesPolicy::from_environment(),
    ))
}

/// Two members met in the network, a client reading the inbox socket of the second.
fn met_in(network: LocalNetwork) -> (Met, InboxClient) {
    let host = network.stand_in_host();
    let pair = network.amy_and_bob_met(&host);
    let inbox = InboxClient::connect(&pair.bob_inbox_socket, 0);
    pair.bob
        .wait_for_event(CLIENT_CONNECTED_EVENT, CLIENT_CONNECTED_WITHIN);
    let met = Met {
        pair,
        network,
        host,
    };
    (met, inbox)
}

impl Met {
    /// A file of that name and contents outside the directories of both members.
    fn file_of(&self, name: &str, contents: &[u8]) -> PathBuf {
        let path = self.network.machine().root.join(name);
        fs::write(&path, contents).unwrap();
        path
    }

    /// Where the file of that name stands at bob once the transfer of the id has arrived.
    fn received_file(&self, id: &Value, name: &str) -> PathBuf {
        self.received_files().join(id.as_str().unwrap()).join(name)
    }
}

/// So many random bytes.
fn random_contents(bytes: u64) -> Vec<u8> {
    let mut contents = Vec::new();
    File::open(RANDOM_SOURCE)
        .unwrap()
        .take(bytes)
        .read_to_end(&mut contents)
        .unwrap();
    contents
}

/// A name that no text holds by chance.
fn random_name() -> String {
    HEXLOWER.encode(&random_contents(TOKEN_BYTES))
}

/// What the member's `send_file` answers for the path.
#[track_caller]
fn send_file(from: &mut Member, to: &str, path: &Path) -> Value {
    from.server_mut()
        .call(SEND_FILE_TOOL, &json!({ "to": to, "path": path }))
}

/// The permission bits of what stands at the path.
fn mode_of(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & PERMISSION_BITS
}

#[test]
fn a_file_goes_to_a_member_points_3_4_6_and_7_a_file_stands_whole_at_its_receiver_which_is_told_one_line()
 {
    let (mut met, mut inbox) = met_with_an_inbox_client("file-arrives");
    let contents = random_contents(SMALL_FILE_BYTES);
    let path = met.file_of("notes of today.bin", &contents);
    fs::set_permissions(&path, Permissions::from_mode(SENDERS_FILE_MODE)).unwrap();

    let sent = send_file(&mut met.pair.amy, BOB, &path);
    let frame = inbox.next_frame(FRAME_WAIT);

    let id = met.pair.amy.server().message_id_of_send(1);
    let received = met.received_file(&id, "notes of today.bin");
    let line = format!("{AMY} sent you a file: {}", received.display());
    assert_eq!(sent, json!({ "delivered": true }));
    assert_eq!(frame["id"], id);
    assert_eq!(frame["from"], json!(AMY));
    assert_eq!(frame["body"], json!(line));
    assert_eq!(met.pair.bob.inbox_bodies(), [json!(line)]);
    assert_eq!(fs::read(&received).unwrap(), contents);
    assert_eq!(mode_of(&received), SPEC_FILE_MODE);
    for directory in received.ancestors().skip(1).take(2) {
        assert_eq!(mode_of(directory), SPEC_DIRECTORY_MODE, "{directory:?}");
    }
    assert_eq!(fs::read(&path).unwrap(), contents);
    assert_eq!(mode_of(&path), SENDERS_FILE_MODE);
}

/// A name as people give them: an accent typed as a mark of its own, and signs joined into one.
const NAME_WITH_MARKS_THAT_JOIN: &str =
    "re\u{301}sume\u{301} \u{1f469}\u{200d}\u{1f4bb}\u{fe0f}.txt";
/// Every end of a range of characters that break a line or turn its direction (point 6).
const DISTURBERS_OF_A_LINE: [char; 9] = [
    '\u{61c}', '\u{200e}', '\u{200f}', '\u{2028}', '\u{2029}', '\u{202a}', '\u{202e}', '\u{2066}',
    '\u{2069}',
];
/// What a sender is told of a file that its receiver could not write (point 9).
const NOT_WRITTEN: &str = "That member's estafette could not write the file on its machine, so it does not have it. Tell that member by `send`, and send the file again once that is mended.";
/// The most bytes of a file that goes to a member (point 5).
const SPEC_FILE_LIMIT_BYTES: u64 = 1_048_576;
/// What the refusal of a send that was not tried begins with.
const NOT_TRIED: &str = "Nothing was sent: ";
/// The kind of direct request a file is, as an events line names it.
const FILE_KIND: &str = "file";
/// The event a member records for each direct request it serves, with how it ended.
const REQUEST_SERVED_EVENT: &str = "direct.request_served";
/// The event a member records when a file that came could not be written.
const FILE_NOT_WRITTEN_EVENT: &str = "inbox.file_not_written";
/// The field of an events line telling how many bytes a request carries (point 13).
const BYTES_FIELD: &str = "bytes";
/// The field of an events line telling how many milliseconds a request took (point 13).
const ELAPSED_FIELD: &str = "elapsed_ms";
/// The field of an events line telling by which way a request went (point 13).
const WAY_FIELD: &str = "way";
/// The way of a request that no relay carried, as an events line names it.
const DIRECT_WAY: &str = "direct";
/// The field of an events line telling that a request bears the id of an earlier one (point 13).
const SECOND_TRY_FIELD: &str = "second_try";
/// The longest a member takes to write an event of a request that has ended: chosen, not measured.
const REQUEST_RECORDED_WITHIN: Duration = Duration::from_secs(10);
/// The id of a file that a test sends itself.
const FORGED_ID: wire::MessageId = [7; 16];
/// The text of `FORGED_ID`, as an events line and a path write it.
const FORGED_ID_TEXT: &str = "07070707-0707-0707-0707-070707070707";
/// How many hexadecimal digits make a text that nothing else holds.
const TOKEN_BYTES: u64 = 32;
/// How the name of the file ends that holds iroh's own lines, the raw trace.
const RAW_TRACE_ENDING: &str = ".raw.jsonl";
/// How many bytes of random contents are looked for at once, too many to be met by chance.
const SOUGHT_BYTES: usize = 12;

/// The events of direct requests of the kind that the member has recorded under the name, once there are so many.
#[track_caller]
fn requests(member: &Member, event: &str, kind: &str, count: usize) -> Vec<TraceLine> {
    member.wait_until(
        &format!("{count} of {event} of kind {kind}"),
        REQUEST_RECORDED_WITHIN,
        |lines| {
            let found: Vec<TraceLine> = lines
                .into_iter()
                .filter(|line| line.event == event && line.value(KIND_FIELD) == Some(&json!(kind)))
                .collect();
            (found.len() >= count).then_some(found)
        },
    )
}

/// How many files the member has set out to send, by the events it has written when a message after them has been acknowledged.
#[track_caller]
fn files_sent_before_a_message(met: &mut Met) -> usize {
    met.pair.amy.server_mut().send(BOB, BODY);
    met.pair.amy.wait_until(
        "the message sent after the files",
        REQUEST_RECORDED_WITHIN,
        |lines| {
            let of_kind = |kind: &str| {
                lines
                    .iter()
                    .filter(|line| {
                        line.event == REQUEST_SENT_EVENT
                            && line.value(KIND_FIELD) == Some(&json!(kind))
                    })
                    .count()
            };
            (of_kind(MESSAGE_KIND) > 0).then(|| of_kind(FILE_KIND))
        },
    )
}

/// A file from a member that nobody has met, as a test makes it itself.
fn forged_file(to: wire::WirePublicKey, name: &str, contents: &[u8]) -> SentFile {
    SentFile {
        v: Version::CURRENT,
        id: FORGED_ID,
        to,
        handle: CAROL.to_owned(),
        attached: false,
        sent_at: wall_clock_ms(),
        name: name.to_owned(),
        contents: contents.to_vec(),
        mac: UNSET_MAC,
    }
}

impl Met {
    /// What bob answers the bytes of a request that the host sends him.
    #[track_caller]
    fn answer_of_bob(&self, sealed: &[u8]) -> MessageAck {
        let answer = self
            .host
            .request_directly(self.pair.bob_card.id, sealed)
            .unwrap();
        match open_response(self.network.keys(), &answer).unwrap() {
            Response::MessageAck(ack) => ack,
            other => panic!("a file is answered by a MessageAck, not {other:?}"),
        }
    }

    /// Makes the directory that holds the files that arrive at bob, of that mode.
    fn make_received_files_of_mode(&self, mode: u32) {
        fs::create_dir(self.received_files()).unwrap();
        fs::set_permissions(self.received_files(), Permissions::from_mode(mode)).unwrap();
    }

    /// The directory of bob's that holds the files that arrived.
    fn received_files(&self) -> PathBuf {
        self.pair
            .bob_inbox_socket
            .with_file_name(RECEIVED_FILES_DIRECTORY)
    }

    /// Every text and trace the two members left on the machine that holds the bytes, but for the paths that may.
    fn files_holding(&self, sought: &[u8], but: &[&Path]) -> Vec<PathBuf> {
        let machine = self.network.machine();
        machine
            .base_directory_files()
            .unwrap()
            .into_iter()
            .chain(machine.run_records().unwrap())
            .filter(|file| !but.contains(&file.as_path()))
            .filter(|file| {
                fs::read(file)
                    .is_ok_and(|text| text.windows(sought.len()).any(|window| window == sought))
            })
            .collect()
    }
}

#[test]
fn a_file_goes_to_a_member_points_4_and_5_a_file_of_the_limit_an_empty_one_a_linked_one_and_two_of_one_name_all_arrive()
 {
    let (mut met, mut inbox) = met_with_an_inbox_client("file-sizes");
    let largest = random_contents(SPEC_FILE_LIMIT_BYTES);
    let elsewhere = met.network.machine().root.join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    let same_name = elsewhere.join("report");
    fs::write(&same_name, "the second").unwrap();
    let link = elsewhere.join("latest");
    let target = met.file_of("dated", b"behind a link");
    symlink(&target, &link).unwrap();
    let sent = [
        (met.file_of("largest", &largest), "largest", largest),
        (
            met.file_of(NAME_WITH_MARKS_THAT_JOIN, b"joined"),
            NAME_WITH_MARKS_THAT_JOIN,
            b"joined".to_vec(),
        ),
        (met.file_of("empty", b""), "empty", Vec::new()),
        (link, "latest", b"behind a link".to_vec()),
        (
            met.file_of("report", b"the first"),
            "report",
            b"the first".to_vec(),
        ),
        (same_name, "report", b"the second".to_vec()),
    ];

    for (number, (path, name, contents)) in (1..).zip(&sent) {
        let answer = send_file(&mut met.pair.amy, BOB, path);
        let frame = inbox.next_frame(FRAME_WAIT);

        assert_eq!(answer, json!({ "delivered": true }), "{path:?}");
        let id = met.pair.amy.server().message_id_of_send(number);
        let received = met.received_file(&id, name);
        assert_eq!(
            frame["body"],
            json!(format!("{AMY} sent you a file: {}", received.display()))
        );
        assert!(fs::symlink_metadata(&received).unwrap().is_file());
        assert!(fs::read(&received).unwrap() == *contents, "{path:?}");
    }
    met.pair.bob.server_mut().end();
    let _next_at_this_runtime_directory = met.network.start_member();
    assert_eq!(
        fs::read_dir(met.received_files()).unwrap().count(),
        sent.len()
    );
}

#[test]
fn a_file_goes_to_a_member_points_3_to_6_what_is_no_file_to_send_is_refused_by_its_path_before_any_connection()
 {
    let (mut met, _inbox) = met_with_an_inbox_client("file-refused");
    let root = met.network.machine().root.to_path_buf();
    let too_large = met.file_of(
        "too-large",
        &vec![0; usize::try_from(SPEC_FILE_LIMIT_BYTES).unwrap() + 1],
    );
    let far_too_large = met.file_of("far-too-large", &vec![0; 3_000_000]);
    let pipe = root.join("pipe");
    assert!(
        Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap()
            .success()
    );
    let link_to_a_directory = root.join("link");
    symlink(&root, &link_to_a_directory).unwrap();
    let shown = |path: &Path| path.display().to_string();
    let not_whole = |path: &str| format!("{path} is no whole path. Give the path from the root.");
    let no_file = |path: &str| format!("{path} is no regular file. Give the path of one file.");
    let unreadable = |path: &Path| {
        format!(
            "{} cannot be read: {}. Give the path of a file that you can read.",
            path.display(),
            File::open(path).unwrap_err()
        )
    };
    let mut cases = vec![
        ("notes".to_owned(), "bad_request", not_whole("notes")),
        ("~/notes".to_owned(), "bad_request", not_whole("~/notes")),
        (String::new(), "bad_request", not_whole("")),
    ];
    for path in [
        shown(&root),
        format!("{}/.", root.display()),
        format!("{}/..", root.display()),
        shown(&link_to_a_directory),
        shown(&pipe),
    ] {
        cases.push((path.clone(), "bad_request", no_file(&path)));
    }
    for path in [root.join("missing"), root.join("n".repeat(256))] {
        cases.push((shown(&path), "bad_request", unreadable(&path)));
    }
    for character in DISTURBERS_OF_A_LINE.into_iter().chain(['\n', '\u{7f}']) {
        let path = shown(&met.file_of(&format!("two{character}parts"), b"x"));
        let told = format!(
            "no file goes under the name of {path}, which holds a control character, or one that breaks a line or turns its direction. Give the file another name."
        );
        cases.push((path, "bad_request", told));
    }
    for (path, bytes) in [(&too_large, 1_048_577), (&far_too_large, 3_000_000)] {
        let path = shown(path);
        let told =
            format!("{path} holds {bytes} bytes, over the limit of 1048576. Send it in parts.");
        cases.push((path, "too_large", told));
    }

    for (path, code, told) in cases {
        assert_eq!(
            send_file(&mut met.pair.amy, BOB, Path::new(&path)),
            json!({ "code": code, "message": format!("{NOT_TRIED}{told}") })
        );
    }
    let path = met.file_of("notes", b"for carol");
    let to_nobody = send_file(&mut met.pair.amy, CAROL, &path);
    assert_eq!(to_nobody["code"], json!("name_unknown"), "{to_nobody}");
    assert_eq!(files_sent_before_a_message(&mut met), 0);
    assert!(!met.received_files().exists());
}

#[test]
fn a_file_goes_to_a_member_point_6_a_name_that_would_leave_its_directory_or_break_the_line_is_refused_by_its_receiver_too()
 {
    let (mut met, _inbox) = met_with_an_inbox_client("file-names");
    let bob = wire::WirePublicKey::from(met.pair.bob_card.id);
    let sealed = |name: &str| {
        seal_request(
            met.network.keys(),
            Request::File(forged_file(bob, name, b"stranger")),
        )
        .unwrap()
    };
    let absolute = met
        .network
        .machine()
        .root
        .join("planted")
        .display()
        .to_string();
    let too_long = "n".repeat(256);

    let disturbing = DISTURBERS_OF_A_LINE.map(|character| format!("a{character}b"));
    for name in disturbing.iter().map(String::as_str).chain([
        "",
        ".",
        "..",
        "../planted",
        "a/b",
        "/",
        &absolute,
        "a\nb",
        "a\u{7f}",
        "a\u{85}b",
        "a\0",
        &too_long,
    ]) {
        let refused = met.answer_of_bob(&sealed(name));

        assert!(!refused.accepted, "{name:?}");
        assert_eq!(refused.reason.as_deref(), Some("refused"), "{name:?}");
    }
    let no_text = {
        let mut bytes = sealed("no text");
        let name = bytes
            .windows(7)
            .position(|window| window == b"no text")
            .unwrap();
        bytes[name] = 0xff;
        let unsealed = bytes.len() - MAC_LEN;
        bytes[unsealed..].copy_from_slice(&[0; MAC_LEN]);
        let mac = met.network.keys().mac(&bytes);
        bytes[unsealed..].copy_from_slice(mac.as_bytes());
        bytes
    };
    assert_eq!(
        met.host.request_directly(met.pair.bob_card.id, &no_text),
        None
    );
    assert!(!met.received_files().exists());
    assert_eq!(met.pair.bob.inbox_bodies(), Vec::<Value>::new());

    let longest = "n".repeat(255);
    assert!(met.answer_of_bob(&sealed(&longest)).accepted);
    assert_eq!(
        fs::read(met.received_files().join(FORGED_ID_TEXT).join(&longest)).unwrap(),
        b"stranger"
    );
}

#[test]
fn a_file_goes_to_a_member_point_9_a_file_that_its_receiver_cannot_write_is_told_to_its_sender_as_not_delivered_with_the_cause()
 {
    let (mut met, _inbox) = met_with_an_inbox_client("file-unwritten");
    let name = random_name();
    let path = met.file_of(&name, b"kept nowhere");
    met.make_received_files_of_mode(CLOSED_TO_WRITING);

    let refused = send_file(&mut met.pair.amy, BOB, &path);
    let recorded = met
        .pair
        .bob
        .wait_for_event(FILE_NOT_WRITTEN_EVENT, REQUEST_RECORDED_WITHIN);
    let bodies = met.pair.bob.inbox_bodies();
    fs::set_permissions(
        met.received_files(),
        Permissions::from_mode(SPEC_DIRECTORY_MODE),
    )
    .unwrap();
    let sent_again = send_file(&mut met.pair.amy, BOB, &path);

    assert_eq!(
        refused,
        json!({
            "code": "refused",
            "message": NOT_WRITTEN,
        })
    );
    assert_eq!(
        recorded.value(MESSAGE_FIELD),
        Some(&met.pair.amy.server().message_id_of_send(1))
    );
    assert!(bodies.is_empty(), "{bodies:?}");
    assert_eq!(
        met.files_holding(b"a file that a member sent could not be written: ", &[])
            .len(),
        1
    );
    assert_eq!(sent_again, json!({ "delivered": true }));
    assert_eq!(
        met.files_holding(name.as_bytes(), &[]),
        Vec::<PathBuf>::new()
    );
}

#[test]
fn a_file_goes_to_a_member_points_9_and_15_a_file_that_its_receiver_can_write_in_part_alone_leaves_nothing_under_its_name()
 {
    const BLOCKS_FEWER_THAN_THE_LARGEST_FILE_HAS: u32 = 1000;
    let network = LocalNetwork::create("file-in-part", &KeptFilesPolicy::from_environment());
    network
        .machine()
        .blocks_of_a_members_file
        .set(Some(BLOCKS_FEWER_THAN_THE_LARGEST_FILE_HAS));
    let (mut met, _inbox) = met_in(network);
    let name = random_name();
    let path = met.file_of(&name, &random_contents(SPEC_FILE_LIMIT_BYTES));

    let refused = send_file(&mut met.pair.amy, BOB, &path);

    assert_eq!(
        refused,
        json!({ "code": "refused", "message": NOT_WRITTEN })
    );
    let id = met.pair.amy.server().message_id_of_send(1);
    let left_in = |directory: &Path| {
        fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect::<Vec<String>>()
    };
    assert_eq!(left_in(&met.received_files()), [id.as_str().unwrap()]);
    assert_eq!(
        left_in(&met.received_files().join(id.as_str().unwrap())),
        Vec::<String>::new()
    );
    assert_eq!(met.pair.bob.inbox_bodies(), Vec::<Value>::new());
    assert_eq!(
        met.files_holding(name.as_bytes(), &[]),
        Vec::<PathBuf>::new()
    );
}

#[test]
fn a_file_goes_to_a_member_point_9_a_second_arrival_of_a_file_that_could_not_be_written_is_told_so_too()
 {
    let (met, _inbox) = met_with_an_inbox_client("file-twice-unwritten");
    let bob = wire::WirePublicKey::from(met.pair.bob_card.id);
    met.make_received_files_of_mode(CLOSED_TO_WRITING);
    let sealed = seal_request(
        met.network.keys(),
        Request::File(forged_file(bob, "notes", b"kept nowhere")),
    )
    .unwrap();

    for _arrival in 0..2 {
        assert_eq!(
            met.answer_of_bob(&sealed).reason.as_deref(),
            Some("not_written")
        );
    }
}

#[test]
fn a_file_goes_to_a_member_point_7_the_line_names_the_sender_as_its_receiver_knows_it() {
    let (met, mut inbox) = met_with_an_inbox_client("file-namesake");
    let bob = wire::WirePublicKey::from(met.pair.bob_card.id);
    let from_another_amy = SentFile {
        handle: AMY.to_owned(),
        ..forged_file(bob, "notes", b"of another amy")
    };
    let sealed = seal_request(met.network.keys(), Request::File(from_another_amy)).unwrap();

    let accepted = met.answer_of_bob(&sealed).accepted;
    let frame = inbox.next_frame(FRAME_WAIT);

    let known_as = format!("{AMY}-2");
    let received = met.received_files().join(FORGED_ID_TEXT).join("notes");
    assert!(accepted);
    assert_eq!(frame["from"], json!(known_as));
    assert_eq!(
        frame["body"],
        json!(format!(
            "{known_as} sent you a file: {}",
            received.display()
        ))
    );
}

#[test]
fn a_file_goes_to_a_member_point_9_a_second_arrival_of_one_transfer_writes_nothing_tells_nothing_and_is_acknowledged()
 {
    let (mut met, _inbox) = met_with_an_inbox_client("file-twice");
    let bob = wire::WirePublicKey::from(met.pair.bob_card.id);
    let sealed = |contents: &[u8]| {
        seal_request(
            met.network.keys(),
            Request::File(forged_file(bob, "notes", contents)),
        )
        .unwrap()
    };

    let first = met.answer_of_bob(&sealed(b"the first"));
    let second = met.answer_of_bob(&sealed(b"the second"));
    let served = requests(&met.pair.bob, REQUEST_SERVED_EVENT, FILE_KIND, 2);
    let received = met.received_files().join(FORGED_ID_TEXT);

    assert!(first.accepted && second.accepted, "{first:?} {second:?}");
    assert_eq!(fs::read(received.join("notes")).unwrap(), b"the first");
    assert_eq!(fs::read_dir(&received).unwrap().count(), 1);
    assert_eq!(met.pair.bob.inbox_bodies().len(), 1);
    assert_eq!(
        served
            .iter()
            .map(|line| (
                line.value(MESSAGE_FIELD).cloned(),
                line.value(SECOND_TRY_FIELD).cloned()
            ))
            .collect::<Vec<_>>(),
        [
            (Some(json!(FORGED_ID_TEXT)), None),
            (Some(json!(FORGED_ID_TEXT)), Some(json!(true)))
        ]
    );
}

/// A member's peer that takes messages, leaves every introduction unanswered, and closes the connection of the first files it reads, so many, in place of an answer.
#[derive(Debug, Clone)]
struct CuttingAnswers {
    keys: NetworkKeys,
    cuts: usize,
    files_read: Arc<Mutex<Vec<SentFile>>>,
}

impl ProtocolHandler for CuttingAnswers {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        while let Ok((mut send, mut receive)) = connection.accept_bi().await {
            let Ok(request) = receive.read_to_end(WIRE_LIMIT_BYTES).await else {
                continue;
            };
            let id = match open_request(&self.keys, &request) {
                Ok(Request::Message(message)) => message.id,
                Ok(Request::File(file)) => {
                    let id = file.id;
                    let read = {
                        let mut files_read = self.files_read.lock().unwrap();
                        files_read.push(file);
                        files_read.len()
                    };
                    if read <= self.cuts {
                        connection.close(0u32.into(), b"");
                        break;
                    }
                    id
                }
                _ => {
                    let open = connection.clone();
                    tokio::spawn(async move {
                        let _unanswered_until_the_connection_closes = send;
                        open.closed().await;
                    });
                    continue;
                }
            };
            let ack = Response::MessageAck(MessageAck {
                v: Version::CURRENT,
                id,
                accepted: true,
                attached: true,
                reason: None,
            });
            send.write_all(&wire::encode(&ack).unwrap()).await.unwrap();
            send.finish().unwrap();
        }
        Ok(())
    }
}

/// Carol, played by the test, whom amy lists and holds a connection to, and the files she has read.
struct CarolCuttingAnswers {
    key: SecretKey,
    files_read: Arc<Mutex<Vec<SentFile>>>,
    _node: ScriptedNode,
}

impl Met {
    /// Carol, who cuts the answers to the first files she reads, so many, once amy has sent her a message.
    #[track_caller]
    fn carol_cutting(&mut self, cuts: usize) -> CarolCuttingAnswers {
        let files_read = Arc::new(Mutex::new(Vec::new()));
        let key = SecretKey::generate();
        let node = ScriptedNode::start_answering_direct(
            key.clone(),
            *self.network.keys().gate_key(),
            self.network.topic(),
            self.network.placement_of_a_member(),
            |_endpoint| CuttingAnswers {
                keys: NetworkKeys::clone(self.network.keys()),
                cuts,
                files_read: Arc::clone(&files_read),
            },
        );
        self.host.broadcast(presence_signed_by(
            self.network.keys(),
            &key,
            CAROL,
            &loopback_address_of(&node),
        ));
        self.pair
            .amy
            .server_mut()
            .peer_within(CAROL, PRESENCE_WAIT, |_carol| true);
        let held_by_a_message = self.pair.amy.server_mut().send(CAROL, BODY);
        assert_eq!(held_by_a_message, json!({ "delivered": true }));
        CarolCuttingAnswers {
            key,
            files_read,
            _node: node,
        }
    }
}

#[test]
fn a_file_goes_to_a_member_point_4_a_file_of_which_nobody_can_know_whether_it_arrived_is_told_as_unknown()
 {
    let (mut met, _inbox) = met_with_an_inbox_client("file-unknown");
    let carol = met.carol_cutting(2);
    let path = met.file_of("notes", b"answered never");

    let sent = send_file(&mut met.pair.amy, CAROL, &path);

    assert_eq!(
        sent,
        json!({ "unknown": "carol may or may not have it. Ask before you send it again." })
    );
    assert_eq!(carol.files_read.lock().unwrap().len(), 2);
}

#[test]
fn a_file_goes_to_a_member_points_9_and_13_a_file_whose_answer_was_cut_goes_once_more_under_its_id_and_is_recorded_as_a_second_try()
 {
    let (mut met, _inbox) = met_with_an_inbox_client("file-cut");
    let carol = met.carol_cutting(1);
    let path = met.file_of("notes", b"sent twice");

    let sent = send_file(&mut met.pair.amy, CAROL, &path);

    let tries = requests(&met.pair.amy, REQUEST_SENT_EVENT, FILE_KIND, 2);
    let id = met.pair.amy.server().message_id_of_send(2);
    assert_eq!(sent, json!({ "delivered": true }));
    let files_read = carol.files_read.lock().unwrap();
    assert_eq!(files_read.len(), 2);
    assert_eq!(files_read[0], files_read[1]);
    assert_eq!(tries.len(), 2);
    for line in &tries {
        assert_eq!(line.value(MESSAGE_FIELD), Some(&id));
        assert_eq!(
            line.value(PEER_FIELD),
            Some(&json!(short_id_text(&carol.key)))
        );
        assert_eq!(line.value(WAY_FIELD), Some(&json!(DIRECT_WAY)));
    }
    assert_eq!(tries[0].value(SECOND_TRY_FIELD), None);
    assert_eq!(tries[0].value(OUTCOME_FIELD), Some(&json!("failed")));
    assert_eq!(tries[1].value(SECOND_TRY_FIELD), Some(&json!(true)));
    assert_eq!(
        tries[1].value(OUTCOME_FIELD),
        Some(&json!(ACKNOWLEDGED_OUTCOME))
    );
}

/// The fields of the events line without those whose values differ from one transfer and one end to the next.
fn told_of_the_transfer(line: &TraceLine) -> Vec<(String, Value)> {
    line.fields()
        .iter()
        .filter(|(name, _value)| {
            !["connection", "connection_source", ELAPSED_FIELD].contains(&name.as_str())
        })
        .cloned()
        .collect()
}

#[test]
fn a_file_goes_to_a_member_points_10_13_and_15_both_ends_tell_a_file_as_they_tell_a_message_and_nowhere_its_name_or_contents()
 {
    let (mut met, mut inbox) = met_with_an_inbox_client("file-traces");
    let token = HEXLOWER.encode(&random_contents(TOKEN_BYTES));
    let raw = random_contents(TOKEN_BYTES);
    let contents = [token.as_bytes(), &raw].concat();
    let name = random_name();
    let path = met.file_of(&name, &contents);

    let sent_message = met.pair.amy.server_mut().send(BOB, BODY);
    let sent_file = send_file(&mut met.pair.amy, BOB, &path);
    let frames = [inbox.next_frame(FRAME_WAIT), inbox.next_frame(FRAME_WAIT)];
    let read = met.pair.bob.inbox_bodies();
    let ids = [1, 2].map(|number| met.pair.amy.server().message_id_of_send(number));
    let received = met.received_file(&ids[1], &name);

    let transfers = [
        (MESSAGE_KIND, &ids[0], BODY.len()),
        (FILE_KIND, &ids[1], contents.len()),
    ];
    for (kind, id, bytes) in transfers {
        let sent = requests(&met.pair.amy, REQUEST_SENT_EVENT, kind, 1);
        let served = requests(&met.pair.bob, REQUEST_SERVED_EVENT, kind, 1);
        let told = |peer: String, outcome: &str| {
            vec![
                (KIND_FIELD.to_owned(), json!(kind)),
                (MESSAGE_FIELD.to_owned(), id.clone()),
                (BYTES_FIELD.to_owned(), json!(bytes)),
                (PEER_FIELD.to_owned(), json!(peer)),
                (WAY_FIELD.to_owned(), json!(DIRECT_WAY)),
                (OUTCOME_FIELD.to_owned(), json!(outcome)),
            ]
        };
        assert_eq!((sent.len(), served.len()), (1, 1), "{kind}");
        assert_eq!(
            told_of_the_transfer(&sent[0]),
            told(short_id_of_node(met.pair.bob_card.id), ACKNOWLEDGED_OUTCOME)
        );
        assert_eq!(
            told_of_the_transfer(&served[0]),
            told(short_id_of_node(met.pair.amy_card.id), "answered")
        );
        assert!(sent[0].value(ELAPSED_FIELD).is_some_and(Value::is_u64));
        assert!(served[0].value(ELAPSED_FIELD).is_some_and(Value::is_u64));
        assert_eq!(
            met.files_holding(id.as_str().unwrap().as_bytes(), &[])
                .len(),
            2,
            "the events files of both ends"
        );
    }

    let sought = [
        token.as_bytes()[..SOUGHT_BYTES].to_vec(),
        raw[..SOUGHT_BYTES].to_vec(),
        HEXLOWER.encode(&raw[..SOUGHT_BYTES]).into_bytes(),
        BASE64.encode(&contents[..SOUGHT_BYTES]).into_bytes(),
        json!(raw[..SOUGHT_BYTES])
            .to_string()
            .trim_matches(['[', ']'])
            .as_bytes()
            .to_vec(),
        HEXLOWER
            .encode(&blake3::hash(&contents).as_bytes()[..SOUGHT_BYTES])
            .into_bytes(),
    ];
    let raw_traces = met
        .network
        .base_directory_files()
        .into_iter()
        .filter(|file| file.to_string_lossy().ends_with(RAW_TRACE_ENDING))
        .filter(|file| fs::metadata(file).unwrap().len() > 0)
        .count();
    assert_eq!(raw_traces, 2, "the raw trace of each end is searched too");
    for part in sought {
        assert_eq!(
            met.files_holding(&part, &[&received]),
            Vec::<PathBuf>::new()
        );
    }
    let told = json!([sent_message, sent_file, frames, read]).to_string();
    assert!(!told.contains(token.get(..SOUGHT_BYTES).unwrap()), "{told}");
    assert_eq!(
        met.files_holding(name.as_bytes(), &[&received]),
        Vec::<PathBuf>::new()
    );
}
