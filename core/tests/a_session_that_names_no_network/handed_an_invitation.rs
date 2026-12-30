//! The start of a session, the doctor and show-peers from the invitation in `ESTAFETTE_INVITATION`, decisions 1 to 7 of spec/session-from-what-it-is-handed.md, through the shipped binary.

use std::fs::TryLockError;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::process::Stdio;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use super::handed_its_key::line_on;
use super::*;
use crate::inbox_socket::assert_takes_a_client;
use crate::invitation_refusals::{
    invitation_from_a_file, refusal_of_an_invitation_to_another_network,
};
use crate::no_key_handed::NO_KEY_HANDED_IN;
use crate::secret_told::{
    SECRET_DEBUG_CASES, assert_no_text_holds_the_secret, holds_a_part_of_the_secret, text_forms_of,
};
use crate::tools_that_need_a_name::calls_that_need_a_name;
use crate::variables_with_another_rule::VARIABLES_WITH_ANOTHER_RULE;
use estafette::config::COMMAND_LOCK_WAIT;
use estafette::crypto::NetworkSecret;
use estafette::invite::{INVITATION_PREFIX, render_invitation};
use estafette::wire::{HostAddr, Invitation, Version, WirePublicKey, WireRelayUrl};
use estafette_trace::{MEMBER_KEY_PREFIX, VARIABLES, Variable};
use iroh::SecretKey;

const INVITATION_VARIABLE: &str = Variable::Invitation.name();
const CARDS_VARIABLE: &str = Variable::CardsDirectory.name();
const INVITED: &str = "handed";
const NEW_HOST_DOMAIN: &str = "relay-three.example";
const SECRET_SEED: u8 = 5;
const OWNER_SEED: u8 = 3;
const FIRST_HOST_SEED: u8 = 7;
const SECOND_HOST_SEED: u8 = 8;
/// Relays of names that no server has.
pub const FIRST_RELAY: &str = "https://relay-one.invalid/";
const SECOND_RELAY: &str = "https://relay-two.invalid/";
const THIRD_RELAY: &str = "https://relay-three.invalid/";
pub const PERMISSION_BITS: u32 = 0o777;
const OWNER_ONLY_FILE_MODE: u32 = 0o600;
const FAILED_CHECK_CODE: i32 = 3;
/// The commands that serve the network of the invitation, by the same rules.
const SERVING_COMMANDS: [&str; 3] = ["mcp", "doctor", "show-peers"];
/// Those of them that a person types, which end where they are refused.
const TYPED_COMMANDS: [&str; 2] = ["doctor", "show-peers"];
/// A test message to a handle that nobody has, on the network of the invitation.
const TEST_SEND: [&str; 5] = ["test-send", INVITED, "nobody", "hello", NO_DEBUG];
/// Each state of a cards directory in which no card of the invited network can be made there.
const CARDS_DIRECTORIES_THAT_TAKE_NO_CARD: [NoCardThere; 6] = [
    NoCardThere {
        tag: "closed-above",
        beneath_cards: None,
        kept_by: KeptBy::Mode(CLOSED_DIRECTORY_MODE),
    },
    NoCardThere {
        tag: "cannot-create",
        beneath_cards: None,
        kept_by: KeptBy::Mode(UNWRITABLE_DIRECTORY_MODE),
    },
    NoCardThere {
        tag: "cannot-write",
        beneath_cards: Some(INVITED),
        kept_by: KeptBy::Mode(UNWRITABLE_DIRECTORY_MODE),
    },
    NoCardThere {
        tag: "closed",
        beneath_cards: Some(INVITED),
        kept_by: KeptBy::Mode(CLOSED_DIRECTORY_MODE),
    },
    NoCardThere {
        tag: "file-above",
        beneath_cards: None,
        kept_by: KeptBy::AFile,
    },
    NoCardThere {
        tag: "file",
        beneath_cards: Some(INVITED),
        kept_by: KeptBy::AFile,
    },
];
/// How many characters lie between two ends at which a test cuts an invitation, fewer than a leaked part has.
const CUTS_APART: usize = 7;
/// The widths a test wraps an invitation at, some narrower and some wider than a secret's text.
const TERMINAL_WIDTHS: [usize; 5] = [20, 40, 60, 80, 120];

/// A cards directory in which no card can be made.
struct NoCardThere {
    /// What tells this state from the others.
    tag: &'static str,
    /// What is kept from the user beneath the cards directory, none where that is the directory itself.
    beneath_cards: Option<&'static str>,
    kept_by: KeptBy,
}

/// What keeps a directory from taking a card.
enum KeptBy {
    /// Its mode.
    Mode(u32),
    /// A file that stands in its place.
    AFile,
}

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

    /// Has the keeper of this home's files make in the invited network a card that carries its name, so a session that joins under it tells which network it serves, beside the empty directory of the configuration.
    #[track_caller]
    fn make_card_told_by_the_invited_network(&self) {
        let made = self
            .command_of(&real_keeper(), &["create", INVITED])
            .env(INVITATION_VARIABLE, line_of(&invitation()))
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(PRIVATE_DIRECTORY_MODE)
            .create(self.root.join(".config/estafette"))
            .unwrap();
    }

    /// The text of the network's file.
    fn network_text(&self, network: &str) -> String {
        fs::read_to_string(self.network_file(network)).unwrap()
    }

    /// The relays the network's file names, in order.
    fn relays_of(&self, network: &str) -> Vec<String> {
        let mut relays: Vec<String> = NetworkConfig::load(&self.network_file(network))
            .unwrap()
            .hosts
            .into_iter()
            .map(|host| host.relay)
            .collect();
        relays.sort();
        relays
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
fn serves_its_network_and_makes_no_other_with_no_command_before_it_decision_1() {
    let home = Home::empty("handed").handed(&line_of(&invitation()));
    let mut session = home.start_session("session", &[]);

    session.shake_hands();

    assert_eq!(home.network_file_names(), [format!("{INVITED}.toml")]);
    assert_eq!(session.standard_error(), "");
}

#[test]
fn serves_its_network_beside_a_local_one_and_others_decision_1() {
    let home = Home::empty("handed-among");
    for network in [LOCAL, "garden"] {
        home.create_network_told_by_its_card(network);
    }
    home.make_card_told_by_the_invited_network();
    let home = home.handed(&line_of(&invitation()));
    let mut session = home.start_session("session", &[]);

    session.shake_hands();

    session.join_as(INVITED);
}

#[test]
fn whose_text_is_empty_serves_the_network_of_the_machine_as_with_none_decision_1() {
    let home = Home::empty("handed-empty").handed("");
    let mut session = home.start_session("session", &[]);

    session.shake_hands();

    assert_eq!(session.standard_error(), LOCAL_CREATED);
    assert_eq!(home.network_file_names(), ["local.owner.key", "local.toml"]);
}

#[test]
fn with_blanks_or_line_ends_around_it_serves_its_network_decision_1() {
    let line = line_of(&invitation());
    for (index, text) in [
        format!("{line}\n"),
        format!("{line}\r\n"),
        format!(" \t{line} \n\n"),
    ]
    .iter()
    .enumerate()
    {
        let home = Home::empty(&format!("blanks-{index}")).handed(text);

        let ended = home.run(&["mcp", NO_DEBUG]);

        assert!(ended.status.success(), "{}", told_by(&ended));
        assert_eq!(
            home.type_to_the_keeper(&["network", "show-invitation", INVITED]),
            format!("{line}\n")
        );
    }
}

#[test]
fn of_blanks_alone_serves_the_network_of_the_machine_as_with_none_decision_1() {
    let home = Home::empty("handed-blanks").handed(" \n");
    let mut session = home.start_session("session", &[]);

    session.shake_hands();

    assert_eq!(session.standard_error(), LOCAL_CREATED);
    assert_eq!(home.network_file_names(), ["local.owner.key", "local.toml"]);
}

#[test]
fn leaves_the_network_file_that_join_leaves_for_every_other_command_decision_2() {
    let line = line_of(&invitation());
    let joined = Home::empty("joined");
    joined.type_to_the_keeper(&["network", "join", &line]);
    let home = Home::empty("file").handed(&line);
    let mut session = home.start_session("session", &[]);

    session.shake_hands();

    assert_eq!(home.network_text(INVITED), joined.network_text(INVITED));
    let mode = fs::metadata(home.network_file(INVITED)).unwrap().mode();
    assert_eq!(mode & PERMISSION_BITS, OWNER_ONLY_FILE_MODE);
    assert_eq!(
        home.type_to_the_keeper(&["network", "show-invitation", INVITED]),
        format!("{line}\n")
    );
}

#[test]
fn adds_the_hosts_the_file_lacks_and_keeps_the_others_decision_2() {
    let home = Home::empty("more-hosts");
    home.type_to_the_keeper(&["network", "join", &line_of(&invitation())]);
    let later = Invitation {
        hosts: vec![host(SECOND_HOST_SEED, SECOND_RELAY)],
        ..invitation()
    };
    let home = home.handed(&line_of(&later));
    let mut session = home.start_session("session", &[]);

    session.shake_hands();

    assert_eq!(home.relays_of(INVITED), [FIRST_RELAY, SECOND_RELAY]);
    assert_eq!(session.standard_error(), "");
}

#[test]
fn says_once_that_running_sessions_must_be_started_again_where_it_gives_the_file_its_first_host_told_at_a_refusal_decision_8()
 {
    let home = Home::empty("first-host");
    let line = line_of(&invitation());
    home.type_to_the_keeper(&["network", "join", &line]);
    let text = home.network_text(INVITED);
    let (above_the_host, _host) = text.split_once("[[hosts]]").unwrap();
    fs::write(
        home.network_file(INVITED),
        format!("{above_the_host}hosts = []\n"),
    )
    .unwrap();
    let home = home.handed(&line);

    let told = ["first", "second"].map(|label| {
        let mut session = home.start_session(label, &[]);
        session.shake_hands();
        session.standard_error()
    });

    assert_eq!(home.relays_of(INVITED), [FIRST_RELAY]);
    assert_eq!(
        told,
        [
            "network handed: this is its first host, so every running session of the network must be started again to reach it\n",
            ""
        ]
    );
}

#[test]
fn leaves_a_file_that_names_every_invited_host_as_it_stands_decision_2() {
    let both = Invitation {
        hosts: vec![
            host(FIRST_HOST_SEED, FIRST_RELAY),
            host(SECOND_HOST_SEED, SECOND_RELAY),
        ],
        ..invitation()
    };
    let home = Home::empty("same-hosts");
    home.type_to_the_keeper(&["network", "join", &line_of(&both)]);
    let kept = format!("# mine\n{}", home.network_text(INVITED));
    fs::write(home.network_file(INVITED), &kept).unwrap();
    let home = home.handed(&line_of(&invitation()));
    let mut session = home.start_session("session", &[]);

    session.shake_hands();

    assert_eq!(home.network_text(INVITED), kept);
}

/// Writes the network's file with a note of the person's and its last host as one learned from a peer that heard it now, and gives its text.
fn write_last_host_as_learned(home: &Home) -> String {
    let heard = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let learned = format!("# mine\n{}heard = {heard}\n", home.network_text(INVITED));
    fs::write(home.network_file(INVITED), &learned).unwrap();
    learned
}

#[test]
fn leaves_a_file_that_learned_the_invited_host_as_it_stands_decision_2() {
    let home = Home::empty("learned-host");
    let line = line_of(&invitation());
    home.type_to_the_keeper(&["network", "join", &line]);
    let learned = write_last_host_as_learned(&home);
    let home = home.handed(&line);
    let mut session = home.start_session("session", &[]);

    session.shake_hands();

    assert_eq!(home.network_text(INVITED), learned);
    assert_eq!(session.standard_error(), "");
}

#[test]
fn is_told_nothing_of_memory_where_an_unwritable_file_learned_the_invited_host_decision_2() {
    let home = Home::empty("learned-unwritable");
    let line = line_of(&invitation());
    home.type_to_the_keeper(&["network", "join", &line]);
    let learned = write_last_host_as_learned(&home);
    let unwritable = home.networks_directory();
    let home = home.with_unwritable(unwritable).handed(&line);
    let mut session = home.start_session("session", &[]);

    session.shake_hands();

    assert_eq!(session.standard_error(), "");
    assert_eq!(home.network_text(INVITED), learned);
}

#[test]
fn keeps_a_learned_host_learned_where_the_invitation_adds_another_decision_2() {
    let home = Home::empty("learned-beside");
    home.type_to_the_keeper(&["network", "join", &line_of(&invitation())]);
    write_last_host_as_learned(&home);
    let config_file = home.network_file(INVITED);
    let learned = NetworkConfig::load(&config_file).unwrap().hosts;
    let both = Invitation {
        hosts: vec![
            host(FIRST_HOST_SEED, FIRST_RELAY),
            host(SECOND_HOST_SEED, SECOND_RELAY),
        ],
        ..invitation()
    };
    let home = home.handed(&line_of(&both));
    let mut session = home.start_session("session", &[]);

    session.shake_hands();

    let hosts = NetworkConfig::load(&config_file).unwrap().hosts;
    assert_eq!(home.relays_of(INVITED), [FIRST_RELAY, SECOND_RELAY]);
    assert!(hosts.contains(&learned[0]), "{hosts:?}");
}

#[test]
fn that_names_a_host_of_the_file_at_another_domain_leaves_the_files_and_says_so_in_one_line_decision_2()
 {
    let home = Home::empty("moved");
    home.type_to_the_keeper(&["network", "join", &line_of(&invitation())]);
    let moved = Invitation {
        hosts: vec![
            host(FIRST_HOST_SEED, SECOND_RELAY),
            host(SECOND_HOST_SEED, THIRD_RELAY),
        ],
        ..invitation()
    };
    let home = home.handed(&line_of(&moved));

    for command in SERVING_COMMANDS {
        let started = home.run(&[command, NO_DEBUG]);

        assert!(
            told_by(&started).starts_with(
                "the invitation in ESTAFETTE_INVITATION names a host of network handed at another domain than the network's file here, and the file's is used, since nothing tells which is newer: https://relay-one.invalid/ stays, not https://relay-two.invalid/. If the host has moved, `estafette network add-host handed '<host address line>'` changes the file\n"
            ),
            "{command}: {}",
            told_by(&started)
        );
        assert_eq!(home.relays_of(INVITED), [FIRST_RELAY, THIRD_RELAY]);
    }
}

#[test]
fn that_writes_the_domain_of_a_host_in_another_way_than_the_file_is_told_nothing_decision_2() {
    let home = Home::empty("same-domain");
    home.type_to_the_keeper(&["network", "join", &line_of(&invitation())]);
    let text_before = home.network_text(INVITED);
    let written_otherwise = Invitation {
        hosts: vec![host(FIRST_HOST_SEED, "https://RELAY-one.invalid")],
        ..invitation()
    };
    let home = home.handed(&line_of(&written_otherwise));
    let mut session = home.start_session("session", &[]);

    session.shake_hands();

    assert_eq!(session.standard_error(), "");
    assert_eq!(home.network_text(INVITED), text_before);
}

#[test]
fn is_refused_where_its_network_name_is_taken_and_nothing_is_written_decision_2() {
    let of_another_secret = Invitation {
        secret: NetworkSecret::from_bytes(bytes_of(OWNER_SEED)),
        ..invitation()
    };
    let of_another_owner = Invitation {
        owner: WirePublicKey::from_bytes(bytes_of(SECRET_SEED)),
        ..invitation()
    };
    for (index, standing) in [of_another_secret, of_another_owner].iter().enumerate() {
        let home = Home::empty(&format!("taken-{index}"));
        home.type_to_the_keeper(&["network", "join", &line_of(standing)]);
        let text_before = home.network_text(INVITED);
        let home = home.handed(&line_of(&invitation()));

        let refusal = format!(
            "network handed already stands here with another secret or owner than the invitation in ESTAFETTE_INVITATION, so nothing was written. To use it as it is, unset ESTAFETTE_INVITATION and give the command the name handed. To put the invited one in its place, end its sessions, and its host if one runs here, and move handed.toml, and handed.owner.key if it is there, out of `{}`. Keep the owner key: without it that network never gets another host",
            home.network_file(INVITED).parent().unwrap().display()
        );

        assert_eq!(home.cause_told_at_a_join("no_network", &[]), refusal);
        for command in TYPED_COMMANDS {
            let refused = home.run(&[command, NO_DEBUG]);

            assert_eq!(refused.status.code(), Some(FAILURE_CODE), "{refused:?}");
            assert_eq!(told_by(&refused), format!("{refusal}\n"));
        }
        assert_eq!(home.network_text(INVITED), text_before);
        assert_eq!(home.network_file_names(), [format!("{INVITED}.toml")]);
    }
}

#[test]
fn is_refused_where_the_network_file_that_stands_is_damaged_and_leaves_it_decision_2() {
    let home = Home::empty("damaged");
    let line = line_of(&invitation());
    home.type_to_the_keeper(&["network", "join", &line]);
    let damaged = "hosts =";
    fs::write(home.network_file(INVITED), damaged).unwrap();
    let home = home.handed(&line);

    let refused = home.cause_told_at_a_join("no_network", &[]);

    assert!(
        refused.starts_with(&home.network_file(INVITED).display().to_string()),
        "{refused}"
    );
    assert_eq!(home.network_text(INVITED), damaged);
}

#[test]
fn that_starts_together_with_another_on_an_empty_home_serves_the_same_whole_file_decision_2() {
    let line = line_of(&invitation());
    for round in 0..STARTS_TOGETHER {
        let home = Home::empty(&format!("handed-together-{round}")).handed(&line);
        let mut sessions = ["first", "second"].map(|label| home.start_session(label, &[]));

        for session in &mut sessions {
            session.shake_hands();
        }

        assert_eq!(
            home.type_to_the_keeper(&["network", "show-invitation", INVITED]),
            format!("{line}\n"),
            "round {round}"
        );
        assert_eq!(
            home.network_file_names(),
            [format!("{INVITED}.toml")],
            "round {round}"
        );
        for session in &sessions {
            assert_eq!(session.standard_error(), "", "round {round}");
        }
    }
}

#[test]
fn serves_from_memory_where_the_networks_directory_cannot_be_written_and_says_so_in_one_line_decision_3()
 {
    let home = Home::empty("unwritable");
    home.make_card_told_by_the_invited_network();
    let unwritable = home.networks_directory();
    let home = home.with_unwritable(unwritable);
    let home = home.handed(&line_of(&invitation()));
    let mut session = home.start_session("session", &[]);

    session.shake_hands();

    assert_eq!(
        session.standard_error(),
        format!(
            "network handed is held in memory alone, since its file cannot be written: {}: Permission denied (os error 13); each start reads the invitation again, and a disk that can be written there keeps the network. Every host learned from now on is held in memory too.\n",
            home.network_file(INVITED).display()
        )
    );
    assert_eq!(home.network_file_names(), Vec::<String>::new());
    session.join_as(INVITED);
}

#[test]
fn serves_from_memory_where_the_config_directory_cannot_be_made_decision_3() {
    let home = Home::empty("no-config");
    home.make_card_told_by_the_invited_network();
    fs::remove_dir(home.root.join(".config/estafette")).unwrap();
    let unwritable = home.root.join(".config");
    let home = home.with_unwritable(unwritable);
    let home = home.handed(&line_of(&invitation()));
    let mut session = home.start_session("session", &[]);

    session.shake_hands();

    assert_eq!(
        session.standard_error(),
        format!(
            "network handed is held in memory alone, since its file cannot be written: {}: Permission denied (os error 13); each start reads the invitation again, and a disk that can be written there keeps the network. Every host learned from now on is held in memory too.\n",
            home.networks_directory().display()
        )
    );
    session.join_as(INVITED);
}

#[test]
fn serves_from_memory_where_only_the_runtime_directory_can_be_written_decision_3() {
    let home = Home::empty("read-only");
    let unwritable = home.root.join("home");
    let home = home.with_unwritable(unwritable.clone());
    let mut home = home.handed(&line_of(&invitation()));
    home.variables
        .push(("HOME", unwritable.to_str().unwrap().to_owned()));
    let mut session = home.start_session("session", &[DEBUG]);

    session.shake_hands();

    let told = session.standard_error();
    session.join_as("ada");
    let lines: Vec<&str> = told.lines().collect();
    let [trace, network] = lines.as_slice() else {
        panic!("two lines: {told}");
    };
    assert!(trace.starts_with("no debug trace is written: "));
    assert!(network.starts_with("network handed is held in memory alone"));
    assert_eq!(fs::read_dir(&unwritable).unwrap().count(), 0);
}

#[test]
fn serves_from_memory_where_its_user_may_not_enter_the_config_directory_decision_3() {
    for closed in [".config", ".config/estafette", ".config/estafette/networks"] {
        let home = Home::empty("closed-config");
        home.make_card_told_by_the_invited_network();
        let directory = home.root.join(closed);
        let home = home.with_closed(directory);
        let home = home.handed(&line_of(&invitation()));
        let mut session = home.start_session("session", &[]);

        session.shake_hands();

        let told = session.standard_error();
        assert!(
            told.starts_with(
                "network handed is held in memory alone, since its file cannot be written: "
            ),
            "{closed}: {told}"
        );
        assert_eq!(told.lines().count(), 1, "{closed}: {told}");
        session.join_as(INVITED);
    }
}

#[test]
fn starts_in_the_home_of_another_user_which_its_own_may_not_enter_decision_3() {
    let home = Home::empty("closed-home");
    let closed = home.root.join("home");
    let home = home.with_closed(closed.clone());
    let mut home = home.handed(&line_of(&invitation()));
    home.variables
        .push(("HOME", closed.to_str().unwrap().to_owned()));
    let mut session = home.start_session("session", &[DEBUG]);

    session.shake_hands();
    let told = session.standard_error();
    let joined = session.call("join", &json!({"name": "ada", "new": true}));

    assert_eq!(joined["joined"], json!("ada"), "{joined}");
    let lines: Vec<&str> = told.lines().collect();
    let [trace, network] = lines.as_slice() else {
        panic!("two lines: {told}");
    };
    assert!(trace.starts_with("no debug trace is written: "), "{told}");
    assert!(
        network.starts_with("network handed is held in memory alone"),
        "{told}"
    );
}

#[test]
fn spares_the_config_directory_to_the_commands_that_read_it_and_to_no_other_decision_3() {
    let home = Home::empty("no-config-commands");
    let config = home.root.join(".config");
    let home = home.with_unwritable(config.clone());
    let home = home.handed(&line_of(&invitation()));

    for arguments in [
        &["list-cards", LOCAL][..],
        &["create-card", LOCAL, LOCAL],
        &["network", "create", LOCAL],
        &["network", "prepare-host", INVITED, NEW_HOST_DOMAIN],
        &["tail", LOCAL, NO_DEBUG],
    ] {
        let refused = home.run(arguments);

        assert_eq!(refused.status.code(), Some(FAILURE_CODE), "{arguments:?}");
        assert_eq!(
            told_by(&refused),
            format!(
                "cannot create {}: Permission denied (os error 13)\n",
                config.join("estafette").display()
            ),
            "{arguments:?}"
        );
    }
    for command in SERVING_COMMANDS {
        let told = told_by(&home.run(&[command, NO_DEBUG]));

        assert!(
            told.starts_with("network handed is held in memory alone"),
            "{command}: {told}"
        );
    }
    let told = told_by(&home.run(&TEST_SEND));
    assert!(
        told.starts_with("network handed is held in memory alone"),
        "{told}"
    );
}

/// Requires the test send to have joined its network and tried its send, which nobody received.
#[track_caller]
fn assert_reached_its_send(ended: &Output) {
    let told = told_by(ended);
    assert!(
        told.starts_with("delivery was not confirmed: name_unknown")
            || told.starts_with("the message was not delivered: "),
        "{told}"
    );
    assert_eq!(told.lines().count(), 1, "{told}");
}

/// The home of a person who has joined the network and has the card anna in it, handed an invitation that adds a host, where the network's file cannot be written.
fn home_with_an_unwritable_file(tag: &str) -> Home {
    let home = Home::empty(tag);
    home.type_to_the_keeper(&["network", "join", &line_of(&invitation())]);
    home.create_member(INVITED, "anna");
    let unwritable = home.networks_directory();
    let later = Invitation {
        hosts: vec![host(SECOND_HOST_SEED, SECOND_RELAY)],
        ..invitation()
    };
    home.with_unwritable(unwritable).handed(&line_of(&later))
}

#[test]
fn serves_the_added_hosts_from_memory_where_the_standing_file_cannot_be_written_decision_3() {
    let home = home_with_an_unwritable_file("unwritable-file");
    let text_before = home.network_text(INVITED);

    let diagnosed = home.run(&["doctor", NO_DEBUG]);

    let report = String::from_utf8(diagnosed.stdout.clone()).unwrap();
    assert!(report.contains(FIRST_RELAY), "{report}");
    assert!(report.contains(SECOND_RELAY), "{report}");
    assert_eq!(
        told_by(&diagnosed),
        format!(
            "the hosts that the invitation adds to network handed are held in memory alone, since its file cannot be written: {}: Permission denied (os error 13); each start reads the invitation again, and a disk that can be written there keeps them. Every host learned from now on is held in memory too.\n",
            home.network_file(INVITED).display()
        )
    );
    assert_eq!(home.network_text(INVITED), text_before);
}

/// The relay that an operator gives the second host.
const MOVED_RELAY: &str = "https://relay-two-moved.invalid/";

/// The home of a person who has joined the network, handed an invitation that adds a host, with the lock of the network's file held until the returned file is dropped.
fn home_beside_a_held_file(tag: &str) -> (Home, File) {
    let home = Home::empty(tag);
    home.type_to_the_keeper(&["network", "join", &line_of(&invitation())]);
    let later = Invitation {
        hosts: vec![host(SECOND_HOST_SEED, SECOND_RELAY)],
        ..invitation()
    };
    let holder = File::open(home.network_file(INVITED)).unwrap();
    holder.lock().unwrap();
    (home.handed(&line_of(&later)), holder)
}

/// What is said where the invited hosts are held in memory alone, another program holding the network's file.
fn told_of_the_held_file(home: &Home) -> String {
    format!(
        "the hosts that the invitation adds to network handed are held in memory alone, since its file cannot be written: {}: another program holds the file; the next start that finds the file free writes them. Every host learned from now on is held in memory too.\n",
        home.network_file(INVITED).display()
    )
}

#[test]
fn spec_3_3_a_session_started_beside_a_held_file_is_served_from_memory_says_so_once_and_saves_nothing()
 {
    let (home, holder) = home_beside_a_held_file("held-at-start");
    let started = Instant::now();
    let mut session = home.start_session("session", &[]);

    session.shake_hands();
    assert!(
        started.elapsed() >= COMMAND_LOCK_WAIT,
        "the start did not stand by for the file"
    );
    drop(holder);
    home.type_to_the_keeper(&[
        "network",
        "add-host",
        INVITED,
        &render_host_line(&host(SECOND_HOST_SEED, MOVED_RELAY)).unwrap(),
    ]);
    let as_the_operator_left_it = home.network_text(INVITED);
    session.take_a_new_card_as("anna");
    session.ends_well_once_its_requests_end();

    assert_eq!(home.relays_of(INVITED), [FIRST_RELAY, MOVED_RELAY]);
    assert_eq!(home.network_text(INVITED), as_the_operator_left_it);
    assert_eq!(
        session
            .standard_error()
            .matches(&told_of_the_held_file(&home))
            .count(),
        1,
        "{}",
        session.standard_error()
    );
}

#[test]
fn no_identity_file_point_3_a_session_started_beside_a_held_file_is_the_member_whose_card_stands_here()
 {
    let (home, _holder) = home_beside_a_held_file("held-member");
    home.create_member(INVITED, "anna");

    assert_is_the_member_whose_card_stands_here(&home);
}

#[test]
fn no_identity_file_point_3_a_session_whose_file_cannot_be_written_is_the_member_whose_card_stands_here_and_the_doctor_says_so()
 {
    let home = home_with_an_unwritable_file("unwritable-member").with_the_key_variable_at("");

    assert_is_the_member_whose_card_stands_here(&home);

    let diagnosed = home.run(&["doctor", NO_DEBUG]);
    let report = String::from_utf8(diagnosed.stdout).unwrap();
    assert_eq!(line_on(&report, "key"), Some(NO_KEY_HANDED_IN));
}

/// Requires a session of the invited network to join as anna by the key of her card.
fn assert_is_the_member_whose_card_stands_here(home: &Home) {
    let mut session = home.start_session("session", &[]);
    session.shake_hands();

    session.join_as("anna");

    let key_file = File::open(home.key_file(INVITED, "anna")).unwrap();
    assert!(
        matches!(key_file.try_lock(), Err(TryLockError::WouldBlock)),
        "the session lives by another key than the one of its card"
    );
}

#[test]
fn spec_3_3_a_command_beside_a_held_file_holds_the_invited_hosts_in_memory_and_says_so() {
    for command in [
        &["doctor", NO_DEBUG][..],
        &["show-peers", NO_DEBUG],
        &TEST_SEND,
    ] {
        let (home, _holder) = home_beside_a_held_file(command[0]);
        let text_before = home.network_text(INVITED);

        let served = home.run(command);

        assert!(
            told_by(&served).contains(&told_of_the_held_file(&home)),
            "{command:?}: {served:?}"
        );
        let report = String::from_utf8(served.stdout.clone()).unwrap();
        assert!(
            command[0] != "doctor" || report.contains(SECOND_RELAY),
            "{command:?}: {report}"
        );
        assert_eq!(home.network_text(INVITED), text_before, "{command:?}");
    }
}

#[test]
fn is_told_nothing_of_memory_where_an_unwritable_file_names_its_hosts_already_decision_3() {
    let home = Home::empty("unwritable-same");
    let line = line_of(&invitation());
    home.type_to_the_keeper(&["network", "join", &line]);
    let unwritable = home.networks_directory();
    let home = home.with_unwritable(unwritable);
    let home = home.handed(&line);
    let mut session = home.start_session("session", &[]);

    session.shake_hands();

    assert_eq!(session.standard_error(), "");
}

#[test]
fn is_refused_a_config_directory_open_to_others_as_with_no_invitation_decision_3() {
    let home = Home::empty("loose");
    home.make_card_told_by_the_invited_network();
    fs::set_permissions(
        home.root.join(".config/estafette"),
        Permissions::from_mode(LOOSE_DIRECTORY_MODE),
    )
    .unwrap();
    let without = home.cause_told_at_a_join("unreachable", &[]);
    let home = home.handed(&line_of(&invitation()));

    let refused = home.cause_told_at_a_join("unreachable", &[]);

    assert_eq!(refused, without);
    assert!(refused.contains(".config/estafette"), "{refused}");
}

#[test]
fn is_refused_a_networks_directory_open_to_others_and_not_served_from_memory_decision_3() {
    let home = Home::empty("loose-networks");
    home.make_card_told_by_the_invited_network();
    let networks = home.networks_directory();
    fs::create_dir(&networks).unwrap();
    fs::set_permissions(&networks, Permissions::from_mode(LOOSE_DIRECTORY_MODE)).unwrap();
    let home = home.handed(&line_of(&invitation()));

    let refusal = format!(
        "{path}: {path} already exists and is",
        path = networks.display()
    );
    let told = home.cause_told_at_a_join("no_network", &[]);
    assert!(told.starts_with(&refusal), "{told}");
    let typed = TYPED_COMMANDS.map(|command| vec![command, NO_DEBUG]);
    for arguments in typed.into_iter().chain([TEST_SEND.to_vec()]) {
        let refused = home.run(&arguments);

        assert_eq!(refused.status.code(), Some(FAILURE_CODE), "{refused:?}");
        assert!(told_by(&refused).starts_with(&refusal), "{refused:?}");
        assert_eq!(home.network_file_names(), Vec::<String>::new());
    }
}

#[test]
fn of_none_is_kept_out_by_a_disk_that_cannot_be_written_as_before_decision_3() {
    let home = Home::empty("unwritable-unhanded");
    home.make_card_told_by_the_invited_network();
    let unwritable = home.networks_directory();
    let home = home.with_unwritable(unwritable);

    assert_eq!(
        home.cause_told_at_a_join("no_network", &[]),
        format!(
            "{}: Permission denied (os error 13)",
            home.owner_key_file(LOCAL).display()
        )
    );
}

#[test]
fn of_none_is_kept_out_where_the_config_directory_cannot_be_made_as_before_decision_3() {
    let home = Home::empty("no-config-unhanded");
    let config = home.root.join(".config");
    let home = home.with_unwritable(config.clone());

    assert_eq!(
        home.cause_told_at_a_join("unreachable", &[]),
        format!(
            "cannot create {}: Permission denied (os error 13)",
            config.join("estafette").display()
        )
    );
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
            "message": concat!(
                "This session did not join: ESTAFETTE_INVITATION holds no invitation: the text is cut short or damaged; put the whole line there that `estafette network show-invitation <network>` prints where the network was made",
                invitation_from_a_file!(),
                "."
            )
        })
    );
}

#[test]
fn that_names_no_host_is_refused_with_the_reason_and_writes_nothing_decision_4() {
    let line = line_with_bytes_changed(
        &Invitation {
            hosts: Vec::new(),
            ..invitation()
        },
        |_bytes| {},
    );
    let home = Home::empty("no-host").handed(&line);
    let refusal = concat!(
        "the invitation in ESTAFETTE_INVITATION names no host, and sessions that share no machine meet through a host alone: where the network was made, make one with `estafette network prepare-host <network> '<domain>'`, and hand over the invitation it has then",
        invitation_from_a_file!()
    );

    assert_eq!(home.cause_told_at_a_join("no_network", &[]), refusal);
    for command in TYPED_COMMANDS {
        let refused = home.run(&[command, NO_DEBUG]);

        assert_eq!(refused.status.code(), Some(USAGE_ERROR_CODE), "{refused:?}");
        assert_eq!(told_by(&refused), format!("{refusal}\n"));
    }
    assert!(!home.networks_directory().exists());
}

#[test]
fn beside_another_name_on_the_command_line_is_refused_decision_5() {
    let home = Home::empty("other-name");
    home.create_network_told_by_its_card("garden");
    let files_before = home.network_file_names();
    let home = home.handed(&line_of(&invitation()));

    let refusal = refusal_of_an_invitation_to_another_network("garden", INVITED);
    assert_eq!(
        home.cause_told_at_a_join("no_network", &["garden"]),
        refusal
    );
    for command in TYPED_COMMANDS {
        let refused = home.run(&[command, NO_DEBUG, "garden"]);

        assert_eq!(refused.status.code(), Some(USAGE_ERROR_CODE), "{refused:?}");
        assert_eq!(told_by(&refused), format!("{refusal}\n"));
    }
    assert_eq!(home.network_file_names(), files_before);
}

#[test]
fn beside_the_name_local_is_refused_by_the_doctor_also_where_no_network_is_here_yet_decisions_5_and_6()
 {
    for (tag, text, refusal) in [
        (
            "another",
            line_of(&invitation()),
            refusal_of_an_invitation_to_another_network(LOCAL, INVITED) + "\n",
        ),
        (
            "none",
            "no invitation".to_owned(),
            concat!(
                "ESTAFETTE_INVITATION holds no invitation: the text must start with `estafette-invite-1:`; put the whole line there that `estafette network show-invitation <network>` prints where the network was made",
                invitation_from_a_file!(),
                "\n"
            )
            .to_owned(),
        ),
    ] {
        let home = Home::empty(&format!("doctor-local-handed-{tag}")).handed(&text);

        let refused = home.run(&["doctor", LOCAL, NO_DEBUG]);

        assert_eq!(refused.status.code(), Some(USAGE_ERROR_CODE), "{refused:?}");
        assert_eq!(told_by(&refused), refusal);
        assert!(refused.stdout.is_empty(), "{refused:?}");
        assert!(!home.networks_directory().exists());
    }
}

#[test]
fn beside_its_own_name_on_the_command_line_serves_its_network_decision_5() {
    let home = Home::empty("own-name").handed(&line_of(&invitation()));
    let mut session = home.start_session("session", &[INVITED]);

    session.shake_hands();

    assert_eq!(home.network_file_names(), [format!("{INVITED}.toml")]);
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

#[test]
fn is_refused_by_prepare_host_in_the_words_a_session_is_refused_in_decision_7() {
    let invited = invitation();
    let of_another_secret = Invitation {
        secret: NetworkSecret::from_bytes(bytes_of(OWNER_SEED)),
        ..invited.clone()
    };
    let of_another_owner = Invitation {
        owner: WirePublicKey::from_bytes(bytes_of(SECRET_SEED)),
        ..invited.clone()
    };
    let of_another_name = Invitation {
        network: "other".to_owned(),
        ..invited.clone()
    };
    let naming_no_host = Invitation {
        hosts: Vec::new(),
        ..invited.clone()
    };
    let home = Home::empty("same-words");
    home.type_to_the_keeper(&["network", "join", &line_of(&invited)]);
    let mut home = home;

    for text in unusable_texts_of(&invited).into_iter().chain([
        line_of(&of_another_secret),
        line_of(&of_another_owner),
        line_of(&of_another_name),
        line_with_bytes_changed(&naming_no_host, |_bytes| {}),
    ]) {
        home = home.handed(&text);

        let told_to_a_session = home.cause_told_at_a_join("no_network", &[INVITED]);
        let typed = home.run(&["show-peers", INVITED, NO_DEBUG]);
        let prepared = home.run(&["network", "prepare-host", INVITED, NEW_HOST_DOMAIN]);

        assert!(!typed.status.success(), "{}", told_by(&typed));
        assert_eq!(
            prepared.status.code(),
            typed.status.code(),
            "{}",
            told_by(&prepared)
        );
        assert_eq!(told_by(&prepared), told_to_a_session + "\n");
    }
}

#[test]
fn whose_relay_is_no_https_url_is_refused_by_the_name_of_what_holds_it_and_never_by_a_file_decision_7()
 {
    let line = line_of(&Invitation {
        hosts: vec![host(FIRST_HOST_SEED, "http://relay-one.invalid/")],
        ..invitation()
    });
    let home = Home::empty("no-https");

    let typed = home.run(&["network", "join", &line]);
    let home = home.handed(&line);
    let handed = home.cause_told_at_a_join("no_network", &[]);

    assert_eq!(
        told_by(&typed),
        "the invitation: the host relay of entry 1 in hosts must be an https URL of at most 128 bytes\n"
    );
    assert_eq!(
        handed,
        concat!(
            "ESTAFETTE_INVITATION: the host relay of entry 1 in hosts must be an https URL of at most 128 bytes; hand over an invitation that `estafette network show-invitation <network>` prints where the network was made",
            invitation_from_a_file!()
        )
    );
}

/// The lines a terminal breaks the text into at the width, as a shell hands them over where no quotes hold them together.
fn wrapped_at(width: usize, text: &str) -> Vec<&str> {
    text.as_bytes()
        .chunks(width)
        .map(|line| std::str::from_utf8(line).unwrap())
        .collect()
}

#[test]
fn typed_after_network_join_unusable_cut_or_wrapped_is_refused_and_told_by_no_error_decision_6() {
    let line = line_of(&invitation());
    let secret = bytes_of(SECRET_SEED);
    let unusable = unusable_texts_of(&invitation());
    let cuts = (INVITATION_PREFIX.len()..line.len())
        .step_by(CUTS_APART)
        .map(|end| vec![line.split_at(end).0]);
    let wrapped = TERMINAL_WIDTHS.map(|width| wrapped_at(width, &line));
    let home = Home::empty("typed");

    for typed in unusable
        .iter()
        .map(|text| vec![text.as_str()])
        .chain(cuts)
        .chain(wrapped)
    {
        let refused = home.run(&[&["network", "join"], typed.as_slice()].concat());

        let context = format!(
            "typed in {} parts, the first of {} characters",
            typed.len(),
            typed[0].len()
        );
        assert!(!refused.status.success(), "{context}");
        home.assert_nothing_holds_the_secret(&secret, &refused, &context);
    }
}

#[test]
fn that_is_served_or_refused_later_is_told_by_no_output_and_no_trace_decision_6() {
    let line = line_of(&invitation());
    let secret = bytes_of(SECRET_SEED);
    let served = Home::empty("told-served").handed(&line);
    let in_memory = Home::empty("told-memory");
    in_memory.make_card_told_by_the_invited_network();
    let unwritable = in_memory.networks_directory();
    let in_memory = in_memory.with_unwritable(unwritable);
    let in_memory = in_memory.handed(&line);
    let taken = Home::empty("told-taken");
    taken.type_to_the_keeper(&[
        "network",
        "join",
        &line_of(&Invitation {
            owner: WirePublicKey::from_bytes(bytes_of(SECRET_SEED)),
            ..invitation()
        }),
    ]);
    let taken = taken.handed(&line);

    for (home, arguments) in [
        (&served, &["mcp"][..]),
        (&served, &["doctor"]),
        (&served, &["show-peers"]),
        (&in_memory, &["mcp"]),
        (&in_memory, &["doctor"]),
        (&in_memory, &["show-peers"]),
        (&taken, &["doctor"]),
        (&taken, &["show-peers"]),
        (&served, &["test-send", INVITED, "nobody", "hello"]),
        (&in_memory, &["test-send", INVITED, "nobody", "hello"]),
        (&taken, &["test-send", INVITED, "nobody", "hello"]),
    ] {
        let ended = home.run(arguments);

        let context = format!("{arguments:?}");
        assert_ne!(home.trace_texts().len(), 0, "{context}");
        home.assert_nothing_holds_the_secret(&secret, &ended, &context);
    }
    for (home, arguments, words) in [
        (&served, &["garden"][..], "of another network than garden"),
        (&taken, &[], "another secret or owner"),
    ] {
        home.assert_told_at_a_join_without_the_secret(&secret, arguments, words, words);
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

#[test]
fn is_judged_by_the_doctor_before_a_session_starts_and_joined_by_it_decision_7() {
    let home = Home::empty("doctor").handed(&line_of(&invitation()));

    let diagnosed = home.run(&["doctor", NO_DEBUG]);

    assert_eq!(
        diagnosed.status.code(),
        Some(FAILED_CHECK_CODE),
        "{diagnosed:?}"
    );
    assert_eq!(verdict_of(&diagnosed, "config").0, "pass");
    let (word, detail) = verdict_of(&diagnosed, "relays");
    assert_eq!(word, "fail");
    assert!(detail.starts_with(FIRST_RELAY), "{detail}");
    assert_eq!(home.network_file_names(), [format!("{INVITED}.toml")]);
}

#[test]
fn is_judged_by_the_doctor_from_memory_where_the_disk_cannot_be_written_decision_7() {
    let home = Home::empty("doctor-memory");
    home.make_card_told_by_the_invited_network();
    let unwritable = home.networks_directory();
    let home = home.with_unwritable(unwritable);
    let home = home.handed(&line_of(&invitation()));

    let diagnosed = home.run(&["doctor", NO_DEBUG]);

    assert_eq!(
        verdict_of(&diagnosed, "config"),
        (
            "pass".to_owned(),
            format!(
                "{} cannot be written: the network is held in memory alone",
                home.network_file(INVITED).display()
            )
        )
    );
    assert_eq!(
        verdict_of(&diagnosed, "cards"),
        ("pass".to_owned(), "cards valid: 1".to_owned())
    );
    assert!(verdict_of(&diagnosed, "relays").1.starts_with(FIRST_RELAY));
}

#[test]
fn is_joined_by_show_peers_which_lists_nobody_where_nobody_is_decision_7() {
    let home = Home::empty("show-peers").handed(&line_of(&invitation()));

    let listed = home.run(&["show-peers", NO_DEBUG]);

    assert!(listed.status.success(), "{listed:?}");
    assert!(listed.stdout.is_empty(), "{listed:?}");
    assert_eq!(home.network_file_names(), [format!("{INVITED}.toml")]);
}

#[test]
fn of_another_network_or_of_none_is_answered_to_a_test_send_as_to_show_peers_decision_7() {
    for (tag, text) in [
        ("another", line_of(&invitation())),
        ("unreadable", "no invitation".to_owned()),
    ] {
        let home = Home::empty(&format!("test-send-{tag}"));
        home.create_network_told_by_its_card("garden");
        let files_before = home.paths();
        let home = home.handed(&text);
        let listed = home.run(&["show-peers", "garden", NO_DEBUG]);

        let sent = home.run(&["test-send", "garden", "nobody", "hello", NO_DEBUG]);

        assert_eq!(sent.status.code(), Some(USAGE_ERROR_CODE), "{sent:?}");
        assert_eq!(sent.status.code(), listed.status.code(), "{tag}");
        assert_eq!(told_by(&sent), told_by(&listed), "{tag}");
        assert!(sent.stdout.is_empty(), "{sent:?}");
        assert_eq!(home.paths(), files_before, "{tag}");
    }
}

#[test]
fn has_a_test_send_leave_the_network_file_that_show_peers_leaves_decision_7() {
    let with_one_host_more = Invitation {
        hosts: vec![host(SECOND_HOST_SEED, SECOND_RELAY)],
        ..invitation()
    };
    for (tag, joined_before, handed) in [
        ("none-stands", None, invitation()),
        ("one-grows", Some(invitation()), with_one_host_more),
    ] {
        let [listing, sending] = ["listing", "sending"].map(|side| {
            let home = Home::empty(&format!("{tag}-{side}"));
            if let Some(before) = &joined_before {
                home.type_to_the_keeper(&["network", "join", &line_of(before)]);
            }
            home.handed(&line_of(&handed))
        });
        let listed = listing.run(&["show-peers", NO_DEBUG]);

        let sent = sending.run(&TEST_SEND);

        assert!(listed.status.success(), "{listed:?}");
        assert_reached_its_send(&sent);
        assert_eq!(
            sending.network_text(INVITED),
            listing.network_text(INVITED),
            "{tag}"
        );
    }
}

#[test]
fn has_a_test_send_name_the_directory_that_takes_no_card_its_cause_and_its_end_as_join_with_new_does_decision_7()
 {
    for state in CARDS_DIRECTORIES_THAT_TAKE_NO_CARD {
        let mut home = Home::empty(&format!("test-send-{}", state.tag));
        let cards = home.root.join("cards");
        fs::create_dir(&cards).unwrap();
        fs::set_permissions(&cards, Permissions::from_mode(PRIVATE_DIRECTORY_MODE)).unwrap();
        let in_the_way = state
            .beneath_cards
            .map_or_else(|| cards.clone(), |name| cards.join(name));
        home = match state.kept_by {
            KeptBy::Mode(mode) => home.with_mode(in_the_way, mode),
            KeptBy::AFile => {
                if in_the_way == cards {
                    fs::remove_dir(&cards).unwrap();
                }
                fs::write(&in_the_way, "").unwrap();
                home
            }
        };
        let mut home = home.handed(&line_of(&invitation()));
        home.variables
            .push((CARDS_VARIABLE, cards.to_str().unwrap().to_owned()));

        let sent = home.run(&TEST_SEND);
        let mut session = home.start_session("session", &[]);
        session.shake_hands();
        let refused = session.call("join", &json!({"name": "ada", "new": true}));
        let answered = refused["message"].as_str().unwrap();

        assert_eq!(sent.status.code(), Some(FAILURE_CODE), "{sent:?}");
        let told = told_by(&sent);
        let named = cards.join(INVITED);
        assert!(told.contains(named.to_str().unwrap()), "{told}");
        assert_eq!(
            answered,
            told_of_no_member("ada", told.trim_end()),
            "{}",
            state.tag
        );
    }
}

#[test]
fn of_none_leaves_the_doctor_and_show_peers_the_network_a_session_would_serve_decision_7() {
    for command in ["doctor", "show-peers"] {
        let home = Home::empty(&format!("unhanded-{command}"));
        home.create_network_told_by_its_card("garden");
        let served = home.run(&[command, NO_DEBUG]);
        assert!(told_by(&served).is_empty(), "{served:?}");
        assert!(
            matches!(served.status.code(), Some(0 | FAILED_CHECK_CODE)),
            "{served:?}"
        );
        home.create_network_told_by_its_card("work");

        let refused = home.run(&[command, NO_DEBUG]);

        assert_eq!(refused.status.code(), Some(USAGE_ERROR_CODE), "{refused:?}");
        assert_eq!(
            told_by(&refused),
            format!(
                "there are several networks here and none is named local: garden, work; name one, as in `estafette {command} garden`\n"
            )
        );
    }
}

#[test]
fn of_none_has_show_peers_end_where_no_network_stands_and_make_none_decision_7() {
    let home = Home::empty("first-show-peers");

    let ended = home.run(&["show-peers", NO_DEBUG]);

    assert_eq!(ended.status.code(), Some(USAGE_ERROR_CODE), "{ended:?}");
    assert!(ended.stdout.is_empty(), "{ended:?}");
    assert_eq!(
        told_by(&ended),
        "there is no network here: `estafette network create local` makes one, `estafette network join '<invitation>'` joins one\n"
    );
    assert!(!home.networks_directory().exists());
}

#[test]
fn is_named_by_the_help_of_each_command_that_reads_it_decision_7() {
    let home = Home::empty("handed-help");
    for command in SERVING_COMMANDS.into_iter().chain([TEST_SEND[0]]) {
        let help = home.run(&[command, "--help"]);

        let words: Vec<String> = String::from_utf8(help.stdout)
            .unwrap()
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        assert!(
            words.join(" ").contains("Where ESTAFETTE_INVITATION holds an invitation: the network it invites to and no other, joined here first"),
            "{command}"
        );
        assert_eq!(
            words.join(" ").contains("else a new network `local`"),
            command == "mcp",
            "{command}"
        );
        assert_eq!(
            words
                .join(" ")
                .contains("a network that has no file here and no invitation"),
            command == "show-peers" || command == TEST_SEND[0],
            "{command}"
        );
    }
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
                    home.cause_told_at_a_join("unreachable", &[DEBUG]),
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

#[test]
fn put_where_a_path_or_a_name_belongs_on_the_command_line_is_refused_by_its_place_decision_6() {
    for (case, MisplacedLine { text, name, .. }) in
        lines_put_where_a_path_belongs().into_iter().enumerate()
    {
        let home = Home::empty("line-as-argument");
        for arguments in [
            &["mcp", "--cards-dir", &text][..],
            &["doctor", LOCAL, "--cards-dir", &text],
            &["create-card", LOCAL, LOCAL, "--cards-dir", &text],
        ] {
            let refused = home.run(arguments);

            let context = format!("text {case}, {}", arguments[0]);
            assert_eq!(refused.status.code(), Some(USAGE_ERROR_CODE), "{context}");
            assert!(
                told_by(&refused)
                    .contains(&format!("--cards-dir holds {name} where a path belongs")),
                "{context}"
            );
            home.assert_nothing_holds_the_secret(&bytes_of(SECRET_SEED), &refused, &context);
        }
        for (arguments, place) in [
            (&["mcp", &text][..], "NETWORK"),
            (&["create-card", LOCAL, &text], "NAME"),
            (
                &["create-card", LOCAL, LOCAL, &text],
                "a member has one name",
            ),
        ] {
            let refused = home.run(arguments);

            let context = format!("text {case}, {place}");
            assert_eq!(refused.status.code(), Some(USAGE_ERROR_CODE), "{context}");
            assert!(told_by(&refused).contains(place), "{context}");
            home.assert_nothing_holds_the_secret(&bytes_of(SECRET_SEED), &refused, &context);
        }
        assert_eq!(fs::read_dir(&home.root).unwrap().count(), 0, "text {case}");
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

#[test]
fn whose_secret_is_given_as_a_domain_is_refused_and_not_repeated_decision_6() {
    let secret = bytes_of(SECRET_SEED);
    let [uppercase, _, lowercase, ..] = text_forms_of(&secret);
    let home = Home::empty("secret-as-domain");
    for domain in [
        lowercase.clone(),
        uppercase,
        format!("{lowercase}.example"),
        format!("relay.{lowercase}"),
    ] {
        let refused = home.run(&["network", "prepare-host", LOCAL, &domain]);

        assert_eq!(refused.status.code(), Some(USAGE_ERROR_CODE), "{refused:?}");
        assert!(told_by(&refused).contains("DOMAIN"), "{refused:?}");
        home.assert_nothing_holds_the_secret(&secret, &refused, "a domain");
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
    assert_eq!(
        shown_texts,
        ["<an argument which may hold a secret, not shown>"; 3]
    );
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
                "message": "invalid value '<an argument which may hold a secret, not shown>' for 'name': a name starts with a lowercase letter and holds only lowercase letters, digits and hyphens, at most 32 characters"
            })
        );
    }
}
