//! The start of a session, the doctor and show-peers from the invitation in `ESTAFETTE_INVITATION`, decisions 1 to 7 of spec/session-from-what-it-is-handed.md, through the shipped binary.

use std::process::Stdio;

use super::*;
use crate::inbox_socket::assert_takes_a_client;
use crate::invitation_refusals::invitation_from_a_file;
use crate::secret_told::{
    SECRET_DEBUG_CASES, assert_no_text_holds_the_secret, holds_a_part_of_the_secret, text_forms_of,
};
use crate::tools_that_need_a_name::calls_that_need_a_name;
use crate::variables_with_another_rule::VARIABLES_WITH_ANOTHER_RULE;
use estafette::crypto::NetworkSecret;
use estafette::invite::{INVITATION_PREFIX, render_invitation};
use estafette::wire::{HostAddr, Invitation, Version, WirePublicKey, WireRelayUrl};
use estafette_trace::{MEMBER_KEY_PREFIX, VARIABLES, Variable};
use iroh::SecretKey;

const INVITATION_VARIABLE: &str = Variable::Invitation.name();
const CARDS_VARIABLE: &str = Variable::CardsDirectory.name();
const INVITED: &str = "handed";
const SECRET_SEED: u8 = 5;
const OWNER_SEED: u8 = 3;
const FIRST_HOST_SEED: u8 = 7;
/// Relays of names that no server has.
pub const FIRST_RELAY: &str = "https://relay-one.invalid/";
/// The commands that serve the network of the invitation, by the same rules.
const SERVING_COMMANDS: [&str; 3] = ["mcp", "doctor", "show-peers"];
/// The widths a test wraps an invitation at, some narrower and some wider than a secret's text.
const TERMINAL_WIDTHS: [usize; 5] = [20, 40, 60, 80, 120];

/// 32 bytes that no other seed gives.
fn bytes_of(seed: u8) -> [u8; 32] {
    *SecretKey::from_bytes(&[seed; 32]).public().as_bytes()
}

/// The host of the seed's key at the relay.
fn host(seed: u8, relay: &str) -> HostAddr {
    HostAddr {
        v: Version::CURRENT,
        id: WirePublicKey::from_bytes(bytes_of(seed)),
        relay: WireRelayUrl::try_from(relay.to_owned()).unwrap(),
    }
}

/// An invitation to the network that the tests hand over, naming one host.
pub fn invitation() -> Invitation {
    Invitation {
        v: Version::CURRENT,
        network: INVITED.to_owned(),
        secret: NetworkSecret::from_bytes(bytes_of(SECRET_SEED)),
        owner: WirePublicKey::from_bytes(bytes_of(OWNER_SEED)),
        hosts: vec![host(FIRST_HOST_SEED, FIRST_RELAY)],
    }
}

/// The invitation's line, as `estafette-keeper network show-invitation` prints it.
pub fn line_of(invitation: &Invitation) -> String {
    render_invitation(invitation).unwrap()
}

/// The line of an invitation, with the wire bytes after its prefix changed.
fn line_with_bytes_changed(invitation: &Invitation, change: impl FnOnce(&mut Vec<u8>)) -> String {
    let mut bytes = estafette::wire::encode(invitation).unwrap();
    change(&mut bytes);
    format!(
        "{INVITATION_PREFIX}{}",
        data_encoding::HEXLOWER.encode(&bytes)
    )
}

/// The text on the standard error of a command that ended.
fn told_by(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).unwrap()
}

impl Home {
    /// Requires that neither a session of the arguments with a debug file, which must refuse the join with the words, nor that file holds the secret in any of its text forms.
    fn assert_told_at_a_join_without_the_secret(
        &self,
        secret: &[u8; 32],
        arguments: &[&str],
        words: &str,
        context: &str,
    ) {
        let mut session = self.start_session("refused", &[&[DEBUG], arguments].concat());
        session.shake_hands();
        let told = session.call("join", &json!({"name": "anna"})).to_string();
        assert!(told.contains(words), "{context}");
        let mut texts = self.trace_texts();
        assert_ne!(texts.len(), 0, "{context}");
        texts.extend([told, session.standard_error()]);
        assert_no_text_holds_the_secret(secret, &texts, context);
    }

    /// This home with the text in the variable for every command from here on.
    pub fn handed(mut self, text: &str) -> Self {
        self.variables = vec![(INVITATION_VARIABLE, text.to_owned())];
        self
    }

    /// The text of every trace file, none when no trace was written.
    pub fn trace_texts(&self) -> Vec<String> {
        fs::read_dir(self.root.join(".local/share/estafette/traces"))
            .into_iter()
            .flatten()
            .map(|file| {
                String::from_utf8_lossy(&fs::read(file.unwrap().path()).unwrap()).into_owned()
            })
            .collect()
    }

    /// Requires that neither the output nor a trace file of this home holds the secret in any of its text forms, whole or in part.
    pub fn assert_nothing_holds_the_secret(
        &self,
        secret: &[u8; 32],
        output: &Output,
        context: &str,
    ) {
        let mut texts = self.trace_texts();
        texts.push(String::from_utf8_lossy(&output.stdout).into_owned());
        texts.push(String::from_utf8_lossy(&output.stderr).into_owned());
        assert_no_text_holds_the_secret(secret, &texts, context);
    }
}

#[test]
fn whose_text_is_torn_serves_its_session_which_is_told_the_cause_at_its_join() {
    let line = line_of(&invitation());
    let (torn, _rest) = line.split_at(line.len() / 2);
    let home = Home::empty("torn").handed(torn);
    let mut session = home.start_session("session", &[]);

    session.shake_hands();
    let told = session.call("join", &json!({"name": "anna"}));

    assert_takes_a_client(&home.root, &session);
    assert_eq!(
        told,
        json!({
            "code": "no_network",
            "message": format!(
                concat!(
                    "This session did not join: ESTAFETTE_INVITATION holds no invitation: the text is cut short or damaged; put the whole line there that `estafette-keeper network show-invitation <network>` prints where the network was made",
                    invitation_from_a_file!(),
                    ". {}"
                ),
                VARIABLES_READ_ONCE
            )
        })
    );
}

/// Texts that hold the invitation's secret and are no invitation anyone can join by.
fn unusable_texts_of(invitation: &Invitation) -> [String; 12] {
    let line = line_of(invitation);
    let hexadecimal = line.strip_prefix(INVITATION_PREFIX).unwrap();
    let secret = data_encoding::HEXLOWER.encode(invitation.secret.as_bytes());
    let mut cut_in_a_byte = line.clone();
    cut_in_a_byte.pop();
    let mut cut_between_bytes = cut_in_a_byte.clone();
    cut_between_bytes.pop();
    [
        hexadecimal.to_owned(),
        format!("estafette-host-1:{hexadecimal}"),
        format!("{INVITATION_PREFIX}{secret}"),
        secret,
        format!("{INVITATION_PREFIX}{}", hexadecimal.to_uppercase()),
        cut_in_a_byte,
        cut_between_bytes,
        line.replacen(':', ":\n", 1),
        line_with_bytes_changed(invitation, |bytes| bytes.push(0)),
        line_with_bytes_changed(invitation, |bytes| bytes[0] = 9),
        line_of(&Invitation {
            network: "Not A Name".to_owned(),
            ..invitation.clone()
        }),
        line_of(&Invitation {
            hosts: vec![host(FIRST_HOST_SEED, "http://relay-one.invalid/")],
            ..invitation.clone()
        }),
    ]
}

#[test]
fn that_cannot_be_read_is_refused_naming_the_variable_and_nothing_of_its_content_decision_6() {
    for case in 0..SECRET_DEBUG_CASES {
        let secret = bytes_of(u8::try_from(case).unwrap());
        let texts = unusable_texts_of(&Invitation {
            secret: NetworkSecret::from_bytes(secret),
            ..invitation()
        });
        let case = usize::try_from(case).unwrap();
        let which = case % texts.len();
        let command = SERVING_COMMANDS[case / texts.len() % SERVING_COMMANDS.len()];
        let home = Home::empty(&format!("unreadable-{case}")).handed(&texts[which]);

        let context = format!("{command}, text {which}");
        if command == "mcp" {
            home.assert_told_at_a_join_without_the_secret(
                &secret,
                &[],
                INVITATION_VARIABLE,
                &context,
            );
            assert!(!home.networks_directory().exists(), "{context}");
            continue;
        }

        let refused = home.run(&[command]);

        assert_eq!(
            refused.status.code(),
            Some(USAGE_ERROR_CODE),
            "{context}: {}",
            told_by(&refused)
        );
        assert!(refused.stdout.is_empty(), "{context}");
        assert!(told_by(&refused).contains(INVITATION_VARIABLE), "{context}");
        assert!(!home.networks_directory().exists(), "{context}");
        assert_ne!(home.trace_texts().len(), 0, "{context}");
        home.assert_nothing_holds_the_secret(&secret, &refused, &context);
    }
}

/// The lines a terminal breaks the text into at the width, as a shell hands them over where no quotes hold them together.
fn wrapped_at(width: usize, text: &str) -> Vec<&str> {
    text.as_bytes()
        .chunks(width)
        .map(|line| std::str::from_utf8(line).unwrap())
        .collect()
}

#[test]
fn that_is_served_or_refused_later_is_told_by_no_output_and_no_trace_decision_6() {
    let line = line_of(&invitation());
    let secret = bytes_of(SECRET_SEED);
    let served = Home::empty("told-served").handed(&line);
    for (home, arguments) in [
        (&served, &["mcp"][..]),
        (&served, &["doctor"]),
        (&served, &["show-peers"]),
        (&served, &["test-send", "nobody", "hello"]),
    ] {
        let ended = home.run(arguments);

        let context = format!("{arguments:?}");
        assert_ne!(home.trace_texts().len(), 0, "{context}");
        home.assert_nothing_holds_the_secret(&secret, &ended, &context);
    }
}

/// The verdict word and the detail of the doctor's check.
fn verdict_of(diagnosed: &Output, check: &str) -> (String, String) {
    let report = String::from_utf8(diagnosed.stdout.clone()).unwrap();
    let line = report
        .lines()
        .find_map(|line| line.strip_prefix(&format!("{check}\t")))
        .unwrap_or_else(|| panic!("no {check} line: {diagnosed:?}"));
    let (word, detail) = line.split_once('\t').unwrap();
    (word.to_owned(), detail.to_owned())
}

/// A text that holds a line with the secret in it, as a slip puts it where a path belongs, with what a refusal calls the line and the variable that takes it.
struct MisplacedLine {
    text: String,
    name: &'static str,
    variable: &'static str,
}

/// The lines that a slip puts where a path belongs.
fn lines_put_where_a_path_belongs() -> Vec<MisplacedLine> {
    let line = line_of(&invitation());
    let [_, _, digits, ..] = text_forms_of(&bytes_of(SECRET_SEED));
    let key = format!("{MEMBER_KEY_PREFIX}{digits}");
    [
        (
            "an invitation",
            "ESTAFETTE_INVITATION",
            vec![
                line.clone(),
                line.get(..line.len() / 2).unwrap().to_owned(),
                line.to_ascii_uppercase(),
                wrapped_at(TERMINAL_WIDTHS[0], &line).join("\n"),
                format!("/srv/{line}/cards"),
                line.replace("invite-1:", "invite-2:"),
            ],
        ),
        (
            "an owner key line",
            "ESTAFETTE_OWNER_KEY",
            vec![format!("estafette-owner-1:{digits}")],
        ),
        (
            "a setup line",
            "ESTAFETTE_HOST_SETUP",
            vec![format!("estafette-host-setup-1:{digits}")],
        ),
        (
            "a member's key",
            KEY_VARIABLE,
            vec![
                key.clone(),
                key.get(..key.len() / 2).unwrap().to_owned(),
                key.to_ascii_uppercase(),
                format!("/srv/{key}/cards"),
            ],
        ),
    ]
    .into_iter()
    .flat_map(|(name, variable, texts)| {
        texts.into_iter().map(move |text| MisplacedLine {
            text,
            name,
            variable,
        })
    })
    .collect()
}

/// The variable that holds the key of a session's member.
const KEY_VARIABLE: &str = Variable::MemberKey.name();
/// The variable that holds the token of the harness's session.
const TOKEN_VARIABLE: &str = "CLAUDE_CODE_MESSAGING_TOKEN";
/// The variable that holds the mark of a session.
const SESSION_MARK_VARIABLE: &str = Variable::SessionMark.name();
/// What the refusal of the line says belongs in the variable, none where the line is not refused there.
fn belongs_in(variable: &str, line: &MisplacedLine) -> Option<&'static str> {
    match variable {
        own if own == line.variable => None,
        TOKEN_VARIABLE => Some("the session's token"),
        KEY_VARIABLE => Some("a member's key"),
        SESSION_MARK_VARIABLE => Some("the mark of a session"),
        other => (!VARIABLES_WITH_ANOTHER_RULE.contains(&other)).then_some("a path"),
    }
}

/// The refusal of the line in the variable where something else belongs.
fn refusal_of_a_line(variable: &str, line: &MisplacedLine, belongs: &str) -> String {
    format!(
        "{variable} holds {} where {belongs} belongs, so it is not shown and nothing was done; take it out, and hand it over through {}",
        line.name, line.variable
    )
}

#[test]
fn put_into_any_other_variable_that_is_read_is_told_nowhere_and_refused_by_its_name_decision_6() {
    let secret = bytes_of(SECRET_SEED);
    let lines = lines_put_where_a_path_belongs();
    for variable in VARIABLES.map(Variable::name) {
        for (case, line) in lines.iter().enumerate() {
            let mut home = Home::empty("line-as-value");
            home.variables = vec![(variable, line.text.clone())];
            let refused_for = belongs_in(variable, line);
            let commands: &[&[&str]] = match (variable, refused_for) {
                (KEY_VARIABLE, _) => &[&["make-key"], &["show-peers"]],
                (_, Some(_)) => &[&["make-key"], &["doctor"]],
                (_, None) => &[&["mcp"], &["make-key"]],
            };
            for arguments in commands {
                let context = format!("{variable}, text {case}, {arguments:?}");

                let ended = home.run(arguments);

                home.assert_nothing_holds_the_secret(&secret, &ended, &context);
                let Some(belongs) = refused_for else {
                    continue;
                };
                assert_eq!(ended.status.code(), Some(USAGE_ERROR_CODE), "{context}");
                assert_eq!(
                    told_by(&ended),
                    refusal_of_a_line(variable, line, belongs) + "\n",
                    "{context}"
                );
                assert_eq!(fs::read_dir(&home.root).unwrap().count(), 0, "{context}");
            }
            if let (Some(belongs), false) = (refused_for, variable == KEY_VARIABLE) {
                assert_eq!(
                    home.cause_told_at_a_join(&[DEBUG], VARIABLES_READ_ONCE),
                    refusal_of_a_line(variable, line, belongs),
                    "{variable}, text {case}"
                );
                let [standard_error] = &home.paths()[..] else {
                    panic!("{variable}, text {case}: {:?}", home.paths());
                };
                assert!(standard_error.ends_with("refused.stderr"));
            }
        }
    }
}

#[test]
fn put_into_the_key_variable_is_told_by_the_doctor_in_no_line_and_no_trace_decision_6() {
    let secret = bytes_of(SECRET_SEED);
    let whole_key = format!("{MEMBER_KEY_PREFIX}{}", text_forms_of(&secret)[2]);
    for (case, line) in lines_put_where_a_path_belongs().into_iter().enumerate() {
        let mut home = Home::empty("line-as-key");
        let verdict = if line.text == whole_key {
            "pass"
        } else {
            "fail"
        };
        home.variables = vec![(KEY_VARIABLE, line.text)];

        let diagnosed = home.run_beside_the_keeper("doctor", &[]);

        assert_eq!(verdict_of(&diagnosed, "key").0, verdict, "text {case}");
        assert!(!home.trace_texts().is_empty(), "text {case}: no trace");
        home.assert_nothing_holds_the_secret(&secret, &diagnosed, &format!("text {case}"));
    }
}

/// The name of a directory that is called by the digest of its content, as a container's volume is.
const PATH_OF_A_DIGEST: &str = "9b74c9897bac770ffc029102a200c5de2f4a1c3e5b6d7f8091a2b3c4d5e6f708";

/// The variables that name the home and the base directories.
const VARIABLES_OF_THE_BASE_DIRECTORIES: [&str; 5] = [
    "HOME",
    "TMPDIR",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_RUNTIME_DIR",
];

#[test]
fn is_not_seen_in_the_home_nor_in_a_base_directory_under_the_name_of_a_digest_decision_6() {
    for variable in VARIABLES_OF_THE_BASE_DIRECTORIES {
        let mut home = Home::empty("digest");
        let named_by_a_digest = home.root.join(PATH_OF_A_DIGEST);
        fs::create_dir(&named_by_a_digest).unwrap();
        home.variables = vec![(variable, named_by_a_digest.display().to_string())];

        let made = home.keeper(&["create", LOCAL]);

        assert!(made.status.success(), "{variable}: {made:?}");
        assert_eq!(told_by(&made), "", "{variable}");

        let listed = home.run_beside_the_keeper("show-peers", &[NO_DEBUG]);

        assert!(listed.status.success(), "{variable}: {listed:?}");
        assert_eq!(told_by(&listed), "", "{variable}");
    }
}

/// Names of directories that hold an id or the name of a line.
const PATHS_OF_AN_ID_OR_THE_NAME_OF_A_LINE: [&str; 5] = [
    "agent-ab94b8c3c767b05ab",
    "84a77d86-06bd-4ae1-b9bc-16ba4e7fd1de",
    "5f04fa50971d86ba37c8646d7ea7b1ae67e41c07",
    "estafette-owner-keys",
    "estafette-cache-1:01",
];

#[test]
fn is_not_seen_by_a_session_in_directories_that_hold_an_id_or_the_name_of_a_line_decision_6() {
    for name in PATHS_OF_AN_ID_OR_THE_NAME_OF_A_LINE {
        let home = Home::empty("id-in-base");
        let directory = home.root.join(name);
        fs::create_dir(&directory).unwrap();

        let served = home
            .command_beside_the_keeper("mcp", &[NO_DEBUG])
            .envs(VARIABLES_OF_THE_BASE_DIRECTORIES.map(|variable| (variable, &directory)))
            .env(CARDS_VARIABLE, &directory)
            .stdin(Stdio::null())
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();

        assert!(served.status.success(), "{name}: {served:?}");
    }
}

#[test]
fn is_not_seen_in_a_path_that_holds_an_id_or_the_name_of_a_line_decision_6() {
    let home = Home::empty("id-in-path");
    for name in PATHS_OF_AN_ID_OR_THE_NAME_OF_A_LINE
        .into_iter()
        .chain([PATH_OF_A_DIGEST])
    {
        let cards = home.root.join(name);

        let [made, listed] = [&["create", LOCAL][..], &["list"]].map(|words| {
            home.command_of(&real_keeper(), words)
                .env(CARDS_VARIABLE, &cards)
                .output_within(COMMAND_ENDS_WITHIN)
                .unwrap()
        });

        assert!(made.status.success(), "{made:?}");
        assert!(
            String::from_utf8(listed.stdout).unwrap().starts_with(LOCAL),
            "{name}"
        );
    }
}

/// The most characters a recipient has before the tools refuse it for its length.
const LONGEST_RECIPIENT: usize = 74;

/// Requires that the tool refuses the arguments and that neither its answer nor standard error holds a part of the secret.
#[track_caller]
fn assert_refused_and_not_repeated(
    session: &mut Session,
    secret: &[u8; 32],
    (tool, arguments): (&str, Value),
) {
    let answer = session.call(tool, &arguments);

    assert!(
        !call_succeeded(&answer) || !answer["not_delivered"].is_null(),
        "{tool}"
    );
    let told = format!("{answer}{}", session.standard_error());
    assert!(
        !holds_a_part_of_the_secret(secret, &told),
        "{tool} repeats a part of the secret"
    );
}

/// A call of each tool that takes a member's name, but `join`, with the text in the place of that name.
fn calls_with_the_text_as_a_name(text: &str, file: &Path) -> Vec<(&'static str, Value)> {
    let arguments_of = |tool| match tool {
        "peers" => Some(json!({"name": text})),
        "send" => Some(json!({"to": text, "message": "hello"})),
        "broadcast" => Some(json!({"to": [text], "message": "hello"})),
        "send_file" => Some(json!({"to": text, "path": file})),
        "inbox" => None,
        unknown => panic!("whether `{unknown}` takes a name does not stand here"),
    };
    calls_that_need_a_name()
        .into_iter()
        .filter_map(|(tool, _arguments)| Some((tool, arguments_of(tool)?)))
        .collect()
}

#[test]
fn given_to_a_tool_as_a_name_is_refused_and_not_repeated_decision_6() {
    let secret = bytes_of(SECRET_SEED);
    let [uppercase, _, lowercase, ..] = text_forms_of(&secret);
    let home = Home::empty("line-to-a-tool");
    let mut unclaimed = home.start_session_beside_the_keeper("unclaimed", &[]);
    unclaimed.shake_hands();
    let mut claimed = home.start_session_beside_the_keeper("claimed", &[]);
    claimed.take_part_as("ana");
    let file = home.root.join("notes");
    fs::write(&file, "hello").unwrap();

    for text in lines_put_where_a_path_belongs()
        .into_iter()
        .map(|line| line.text)
        .chain([uppercase, lowercase])
    {
        for call in [
            ("join", json!({"name": text})),
            ("join", json!({"name": text, "new": true})),
        ] {
            assert_refused_and_not_repeated(&mut unclaimed, &secret, call);
        }
        let longest_recipient = text.get(..text.len().min(LONGEST_RECIPIENT)).unwrap();
        for name in [longest_recipient, &text] {
            for call in calls_with_the_text_as_a_name(name, &file) {
                assert_refused_and_not_repeated(&mut claimed, &secret, call);
            }
        }
    }
    let listed = home.type_to_the_keeper(&["list"]);
    assert!(listed.starts_with("ana\t"), "{listed}");
    assert_eq!(listed.lines().count(), 1, "{listed}");
}

#[test]
fn given_as_the_path_of_a_card_is_refused_and_not_repeated_of_a_key_is_handed_in_decision_4() {
    let secret = bytes_of(SECRET_SEED);
    let home = Home::empty("line-as-card");
    let mut session = home.start_session_beside_the_keeper("session", &[]);
    session.shake_hands();

    for line in lines_put_where_a_path_belongs() {
        for card in [line.text.clone(), format!("/{}.card.md", line.text)] {
            let call = ("join", json!({"name": "ana", "new": true, "card": card}));
            assert_refused_and_not_repeated(&mut session, &secret, call);
        }
    }
}

#[test]
fn whose_agent_gives_a_key_as_the_path_of_a_file_is_refused_without_it_of_a_key_is_handed_in_decision_4()
 {
    let [_, _, digits, ..] = text_forms_of(&bytes_of(SECRET_SEED));
    let home = Home::empty("key-as-file");
    let mut session = home.start_session_beside_the_keeper("session", &[]);
    session.take_part_as("ana");

    let refused = session.call(
        "send_file",
        &json!({"to": "ben", "path": format!("{MEMBER_KEY_PREFIX}{digits}")}),
    );

    let without_the_key = json!({
        "code": "bad_request",
        "message": format!("Nothing was sent: {NOT_SHOWN} is no whole path. Give the path from the root.")
    });
    assert!(
        refused == without_the_key,
        "the refusal says something else, not shown here since it may hold the key"
    );
}

#[test]
fn whose_agent_gives_a_card_with_many_digits_in_its_path_reads_that_path_in_the_refusal_of_a_key_is_handed_in_decision_4()
 {
    let home = Home::empty("digits-as-card");
    let mut session = home.start_session_beside_the_keeper("session", &[]);
    session.shake_hands();

    let refused = session.call(
        "join",
        &json!({"name": "ana", "new": true, "card": "0123456789ab.md"}),
    );

    assert_eq!(
        refused,
        json!({
            "code": "card_refused",
            "message": "A card's file is given by its whole path and its name ends in card.md; 0123456789ab.md is not. Nothing was joined."
        })
    );
}

#[test]
fn that_is_a_key_given_as_the_card_of_the_start_is_told_nowhere_of_a_key_is_handed_in_decision_4() {
    let secret = bytes_of(SECRET_SEED);
    let [_, _, digits, ..] = text_forms_of(&secret);
    let home = Home::empty("key-as-card");
    let key = format!("{MEMBER_KEY_PREFIX}{digits}");
    let mut session = home.start_session_beside_the_keeper("session", &[DEBUG, "--card", &key]);
    session.shake_hands();

    let joined = session.call("join", &json!({"name": "ana", "new": true}));
    let listed = session.call("peers", &json!({}));

    assert_eq!(joined["joined"], json!("ana"));
    assert!(
        [&joined, &listed].iter().any(|answer| answer["note"]
            .as_str()
            .is_some_and(|note| note.contains("may hold a secret, not shown> is not."))),
        "no note tells of the refused card"
    );
    let mut told = home.trace_texts();
    assert!(!told.is_empty(), "no trace");
    told.extend([
        joined.to_string(),
        listed.to_string(),
        session.standard_error(),
    ]);
    assert_no_text_holds_the_secret(&secret, &told, "a key as the card of the start");
}

/// The most characters a handle has before a suffix is assigned to it.
const LONGEST_HANDLE: usize = 32;

#[test]
fn is_hidden_by_broadcast_which_shows_every_recipient_that_is_a_handle_decision_6() {
    let [_, _, secret, ..] = text_forms_of(&bytes_of(SECRET_SEED));
    let digits_from_a_letter = format!("a{secret}");
    let longest_handle = digits_from_a_letter.get(..LONGEST_HANDLE).unwrap();
    let past_the_longest_handle = digits_from_a_letter.get(..=LONGEST_HANDLE).unwrap();
    let with_a_suffix = format!("{longest_handle}-2");
    let given_by_this_node = format!("{with_a_suffix}-2");
    let handles = [
        "agent-ab94b8c3c767b05ab",
        "agent-0123456789abcdef0",
        "zed",
        longest_handle,
        &with_a_suffix,
        &given_by_this_node,
    ];
    let texts_that_are_none = [past_the_longest_handle, &secret, "0123456789ab"];
    let recipients = [&handles[..], &texts_that_are_none].concat();
    let home = Home::empty("recipients");
    let mut session = home.start_session_beside_the_keeper("session", &[]);
    session.take_part_as("ana");

    let answer = session.call("broadcast", &json!({"to": recipients, "message": "hello"}));

    let shown: Vec<&str> = answer["not_delivered"][0]["to"]
        .as_array()
        .unwrap()
        .iter()
        .map(|name| name.as_str().unwrap())
        .collect();
    let (shown_handles, shown_texts) = shown.split_at(handles.len());
    assert_eq!(shown_handles, handles);
    assert_eq!(shown_texts, [NOT_SHOWN; 3]);
}

#[test]
fn given_to_join_as_a_name_is_refused_by_the_argument_and_the_rule_decision_6() {
    let home = Home::empty("words-to-a-tool");
    let mut session = home.start_session_beside_the_keeper("session", &[]);
    session.shake_hands();
    let line = line_of(&invitation());

    for new in [false, true] {
        let refused = session.call("join", &json!({"name": line, "new": new}));

        assert_eq!(
            refused,
            json!({
                "code": "bad_request",
                "message": format!("invalid value '{NOT_SHOWN}' for 'name': a name starts with a lowercase letter and holds only lowercase letters, digits and hyphens, at most 32 characters")
            })
        );
    }
}
