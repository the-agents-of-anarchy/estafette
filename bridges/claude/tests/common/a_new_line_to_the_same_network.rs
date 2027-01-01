//! A session that comes back beside another line of the network it was kept in, the points under "How it is seen to hold" of spec/a-new-line-to-the-same-network.md, through the plugin's hooks and its start of the server.

use std::collections::BTreeSet;
use std::fs;
use std::io;

use serde_json::json;

use super::{
    AN_INVITATION, ANNAS_CARD_PATH, BENS_NAME, CLEARED_SESSION, DIGEST_OF_AN_INVITATION,
    DOMAIN_LEADING_NOWHERE, ESTAFETTE_PROGRAM, ESTAFETTE_THAT_TELLS_ITS_NETWORK, Fixture,
    INVITATION_VARIABLE, NETWORK, OWN_NAME, PluginMachine, SECRET_DIGITS, SESSION, Variable,
    install_program, one_line, places_holding_a_piece_of, said_by_a_member,
    said_by_a_server_that_asks_for, server_words,
};

/// A made-up invitation with what it is known by: the SHA-256 of its line, as another program than the plugin's made it, and a made-up mark of its network.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvitationLine {
    pub text: &'static str,
    pub digest: &'static str,
    pub mark_of_its_network: &'static str,
}

pub const X: InvitationLine = InvitationLine {
    text: AN_INVITATION,
    digest: DIGEST_OF_AN_INVITATION,
    mark_of_its_network: "5d0c3b1a99e24f7786a1c0de4b2f6e83",
};
/// The line of X printed anew once its network has another host.
pub const X_ANEW: InvitationLine = InvitationLine {
    text: "estafette-invitation-1:qzjxvkwqzh-rlsgwtpmnu",
    digest: "7f44b232b101f9cbaf89f247ed72f69aa3734ab61b3763a30a4c4cb6d0674fc0",
    mark_of_its_network: X.mark_of_its_network,
};
/// An invitation to another network.
pub const Y: InvitationLine = InvitationLine {
    text: "estafette-invitation-1:pxgyqmzkvj",
    digest: "9bd4b9fd7259358d81bf027c360fbf7d9349bf2fa5e5a36ba3e3f94d20376ef0",
    mark_of_its_network: "e1f7a2046c9b4d3e8f50b7c61a2d9384",
};

/// Where the card stands that anna is given later than her first.
const ANNAS_LATER_CARD_PATH: &str = "/work/anna-later.card.md";
const INVITED: &str = "invited";
const ELSEWHERE: &str = "elsewhere";
const TEAM: &str = "team";

/// What the member of an invitation is told whom another one may lead elsewhere.
const TOLD_THAT_IT_MAY_BE_ELSEWHERE: &str = "This conversation was `anna` in the network of an earlier `ESTAFETTE_INVITATION`, and the shell of this Claude Code now holds an `ESTAFETTE_INVITATION` that may lead to another network, where `anna` may be another member; call `join` or `send` here only if the user wants you to be that one; else ask the user to start Claude Code with that invitation again; after a `join` here this conversation stays in the network it joins.";

/// The record of anna that the plugin of 0.7.1 left, with the network where it knew one.
fn record_by_0_7_1(network: Option<&str>, line: InvitationLine) -> String {
    let network = network.map_or_else(String::new, |network| format!("network-{network}\n"));
    format!("{OWN_NAME}\n{network}invitation-{}\n", line.digest)
}

/// The record of anna that this plugin leaves beside a program that tells marks.
fn record_with_the_mark(network: Option<&str>, line: InvitationLine) -> String {
    format!(
        "{}mark-{}\n",
        record_by_0_7_1(network, line),
        line.mark_of_its_network
    )
}

/// What the server of a session is started with in the network that its invitation leads to.
fn started_as(name: Option<&str>, card: Option<&str>, network: &str) -> String {
    let words = name.map_or_else(|| vec!["mcp".to_owned()], |name| server_words(name, card));
    format!("{} in {network}\n", words.join(" "))
}

impl PluginMachine {
    /// A machine whose program tells each invitation's network, and its mark, with a card of anna that stands at the path it gives.
    fn that_tells_marks() -> io::Result<(Self, String)> {
        let (machine, card) = Self::that_tells_no_marks()?;
        machine.knows_the_networks_of(&[(X, INVITED), (X_ANEW, INVITED), (Y, ELSEWHERE)])?;
        Ok((machine, card))
    }

    /// The same whose program refuses to show a mark, as 0.7.1 does, and says of no network where it is.
    fn that_tells_no_marks() -> io::Result<(Self, String)> {
        let machine = Self::new()?;
        install_program(
            &machine.fixture,
            ESTAFETTE_PROGRAM,
            ESTAFETTE_THAT_TELLS_ITS_NETWORK,
        )?;
        let card = machine.standing_card(ANNAS_CARD_PATH)?;
        Ok((machine, card))
    }

    /// Claude Code is started from here on with that invitation in its environment.
    fn is_invited_by(&mut self, line: InvitationLine) {
        self.persons_variables = vec![(INVITATION_VARIABLE, line.text.into())];
    }

    /// The program fails from here on to show the mark of any network, and still tells where a server is.
    fn shows_no_mark_any_more(&self) -> io::Result<()> {
        let without_a_mark = |line| InvitationLine {
            mark_of_its_network: "",
            ..line
        };
        self.knows_the_networks_of(&[
            (without_a_mark(X), INVITED),
            (without_a_mark(X_ANEW), INVITED),
            (without_a_mark(Y), ELSEWHERE),
        ])
    }

    /// The program shows the mark of each network again.
    fn shows_marks_again(&self) -> io::Result<()> {
        self.knows_the_networks_of(&[(X, INVITED), (X_ANEW, INVITED), (Y, ELSEWHERE)])
    }

    /// Keeps anna with her card as the plugin of 0.7.1 left them, which she had joined with by the invitation, in the network where it knew one.
    fn kept_anna_by_0_7_1(
        &self,
        network: Option<&str>,
        line: InvitationLine,
        card: &str,
    ) -> io::Result<()> {
        self.keeps_as_the_name_of(SESSION, &record_by_0_7_1(network, line))?;
        let folder = network.map_or_else(
            || format!("invitation-{}", line.digest),
            |network| format!("network-{network}"),
        );
        let kept = self
            .plugin_data()
            .join("card-paths-of-networks")
            .join(folder);
        fs::create_dir_all(&kept)?;
        fs::write(kept.join(OWN_NAME), format!("{card}\n"))
    }

    /// What the server of the session is started with, and what the session is told then as it is resumed, at a compaction, and after a `/clear`.
    fn given_and_told(&self) -> io::Result<(String, [String; 3])> {
        let given = self.arguments_of_the_server_of(SESSION)?;
        let told = [
            self.told_at_the_start_of(SESSION, "resume")?,
            self.told_at_the_start_of(SESSION, "compact")?,
            self.switched((SESSION, "clear"), (CLEARED_SESSION, "clear"))?,
        ];
        Ok((given, told))
    }
}

/// Wants nobody to have been started, and the session to have been told at each moment that its network may be another.
#[track_caller]
fn assert_led_elsewhere(machine: &PluginMachine, network: &str) {
    let (given, told) = machine.given_and_told().unwrap();

    assert_eq!(given, started_as(None, None, network));
    assert_eq!(
        told,
        std::array::from_fn(|_| one_line(&[TOLD_THAT_IT_MAY_BE_ELSEWHERE]))
    );
}

#[test]
fn a_new_line_point_1_beside_another_line_of_its_network_a_session_gets_its_name_and_its_card_and_hears_of_no_other_network()
 {
    for network in [None, Some(TEAM)] {
        let (mut machine, card) = PluginMachine::that_tells_marks().unwrap();
        machine.is_invited_by(X);
        if let Some(network) = network {
            machine
                .keeps_as_the_name_of(SESSION, &record_with_the_mark(Some(network), X))
                .unwrap();
        }
        machine.joined_with_card(SESSION, OWN_NAME, &card).unwrap();
        machine.is_invited_by(X_ANEW);

        let (given, told) = machine.given_and_told().unwrap();

        assert_eq!(given, started_as(Some(OWN_NAME), Some(&card), INVITED));
        assert!(
            told.iter()
                .all(|line| !line.contains("another network")
                    && !line.contains("This conversation was")),
            "{network:?}: {told:?}"
        );
        assert_eq!(
            machine.record_of_the_session(CLEARED_SESSION),
            Some(record_with_the_mark(network, X_ANEW))
        );
    }
}

#[test]
fn a_new_line_point_2_beside_a_line_of_another_network_a_session_is_nobody_and_told_so_as_before() {
    let (mut machine, card) = PluginMachine::that_tells_marks().unwrap();
    machine.is_invited_by(X);
    machine.joined_with_card(SESSION, OWN_NAME, &card).unwrap();
    machine.is_invited_by(Y);

    assert_led_elsewhere(&machine, ELSEWHERE);

    assert_eq!(
        machine.record_of_the_session(SESSION),
        Some(record_with_the_mark(None, X))
    );
}

#[test]
fn a_new_line_point_3_a_session_kept_by_0_7_1_gets_a_mark_beside_its_own_line_and_comes_back_with_its_card_beside_a_new_one()
 {
    for network in [None, Some(TEAM)] {
        for said_at_the_resume in [
            said_by_a_member(OWN_NAME),
            said_by_a_server_that_asks_for(OWN_NAME),
        ] {
            let context = format!("{network:?}, {said_at_the_resume:?}");
            let (mut machine, card) = PluginMachine::that_tells_marks().unwrap();
            machine.kept_anna_by_0_7_1(network, X, &card).unwrap();
            machine.is_invited_by(X);

            let beside_its_line = machine.arguments_of_the_server_of(SESSION).unwrap();
            machine.its_server_says(&said_at_the_resume).unwrap();
            machine.told_at_the_start_of(SESSION, "resume").unwrap();
            let kept = machine.record_of_the_session(SESSION);
            machine.is_invited_by(X_ANEW);
            let beside_a_new_line = machine.arguments_of_the_server_of(SESSION).unwrap();

            let as_anna = started_as(Some(OWN_NAME), Some(&card), INVITED);
            assert_eq!(beside_its_line, as_anna, "{context}");
            assert_eq!(kept, Some(record_with_the_mark(network, X)), "{context}");
            assert_eq!(beside_a_new_line, as_anna, "{context}");
        }
    }
}

#[test]
fn a_new_line_point_4_a_session_kept_by_0_7_1_is_nobody_at_once_beside_a_new_line_and_told_so_as_before()
 {
    let (mut machine, card) = PluginMachine::that_tells_marks().unwrap();
    machine.kept_anna_by_0_7_1(None, X, &card).unwrap();
    machine.is_invited_by(X_ANEW);

    assert_led_elsewhere(&machine, INVITED);

    assert_eq!(
        machine.record_of_the_session(SESSION),
        Some(record_by_0_7_1(None, X))
    );
    machine.is_invited_by(X);
    assert_eq!(
        machine.arguments_of_the_server_of(SESSION).unwrap(),
        started_as(Some(OWN_NAME), Some(&card), INVITED),
        "beside its own line again"
    );
}

#[test]
fn a_new_line_point_5_beside_a_program_without_the_command_the_lines_alone_tell_networks_apart() {
    for (at_hand, comes_back) in [(X, true), (X_ANEW, false), (Y, false)] {
        for was_kept_by_0_7_1 in [false, true] {
            let (mut machine, card) = PluginMachine::that_tells_no_marks().unwrap();
            machine.is_invited_by(X);
            if was_kept_by_0_7_1 {
                machine.kept_anna_by_0_7_1(None, X, &card).unwrap();
            } else {
                machine.joined_with_card(SESSION, OWN_NAME, &card).unwrap();
            }
            machine.is_invited_by(at_hand);

            if comes_back {
                assert_eq!(
                    machine.arguments_of_the_server_of(SESSION).unwrap(),
                    started_as(Some(OWN_NAME), Some(&card), "none")
                );
            } else {
                assert_led_elsewhere(&machine, "none");
            }
            assert_eq!(
                machine.record_of_the_session(SESSION),
                Some(record_by_0_7_1(None, X)),
                "{at_hand:?}, kept by 0.7.1: {was_kept_by_0_7_1}"
            );
        }
    }
}

#[test]
fn a_new_line_point_6_no_file_holds_a_part_of_an_invitation_and_the_mark_stands_in_the_record_and_the_cards_folder_alone()
 {
    let (mut machine, card) = PluginMachine::that_tells_marks().unwrap();
    for line in [X, X_ANEW] {
        machine.is_invited_by(line);
        machine.joined_with_card(SESSION, OWN_NAME, &card).unwrap();
        machine.given_and_told().unwrap();
    }

    for line in [X, X_ANEW] {
        assert_eq!(
            places_holding_a_piece_of(line.text, &machine.plugin_data()).unwrap(),
            Vec::<String>::new()
        );
    }
    let mut places = BTreeSet::new();
    for (path, _) in machine.kept().unwrap() {
        let place = path.strip_prefix(machine.plugin_data()).unwrap();
        let holds_the_mark = path.is_file()
            && fs::read_to_string(&path)
                .unwrap()
                .contains(X.mark_of_its_network);
        if holds_the_mark || place.to_string_lossy().contains(X.mark_of_its_network) {
            places.insert(place.display().to_string());
        }
    }
    let folder = format!("card-paths-of-networks/mark-{}", X.mark_of_its_network);
    assert_eq!(
        places,
        BTreeSet::from([
            format!("names/{SESSION}"),
            format!("names/{CLEARED_SESSION}"),
            format!("{folder}/{OWN_NAME}"),
            folder,
        ])
    );
}

#[test]
fn a_new_line_point_8_a_kept_mark_outlasts_a_program_that_shows_none_and_the_session_comes_back_with_its_later_card()
 {
    for is_cleared_meanwhile in [false, true] {
        let (mut machine, card) = PluginMachine::that_tells_marks().unwrap();
        let later_card = machine.standing_card(ANNAS_LATER_CARD_PATH).unwrap();
        machine.is_invited_by(X);
        machine.joined_with_card(SESSION, OWN_NAME, &card).unwrap();

        machine.shows_no_mark_any_more().unwrap();
        let beside_its_line = machine.arguments_of_the_server_of(SESSION).unwrap();
        machine.told_at_the_start_of(SESSION, "resume").unwrap();
        machine
            .joined_with_card(SESSION, OWN_NAME, &later_card)
            .unwrap();
        let session = if is_cleared_meanwhile {
            machine
                .switched((SESSION, "clear"), (CLEARED_SESSION, "clear"))
                .unwrap();
            CLEARED_SESSION
        } else {
            SESSION
        };
        let kept = machine.record_of_the_session(session);
        machine.shows_marks_again().unwrap();
        machine.is_invited_by(X_ANEW);
        let beside_a_new_line = machine.arguments_of_the_server_of(session).unwrap();

        let context = format!("cleared meanwhile: {is_cleared_meanwhile}");
        let as_anna_with = |card: &str| started_as(Some(OWN_NAME), Some(card), INVITED);
        assert_eq!(beside_its_line, as_anna_with(&card), "{context}");
        assert_eq!(kept, Some(record_with_the_mark(None, X)), "{context}");
        assert_eq!(beside_a_new_line, as_anna_with(&later_card), "{context}");
    }
}

#[test]
fn a_new_line_point_9_a_session_kept_by_0_7_1_gets_a_mark_beside_its_own_line_though_no_server_starts()
 {
    let (mut machine, card) = PluginMachine::that_tells_marks().unwrap();
    machine.kept_anna_by_0_7_1(None, X, &card).unwrap();
    machine.is_invited_by(X);
    fs::remove_file(machine.keeper()).unwrap();

    let why_none_starts = machine.why_no_server_starts_for(SESSION).unwrap();
    machine.told_at_the_start_of(SESSION, "resume").unwrap();

    assert!(why_none_starts.is_some());
    assert_eq!(
        machine.record_of_the_session(SESSION),
        Some(record_with_the_mark(None, X))
    );
}

#[test]
fn a_new_line_decision_4_a_start_by_another_key_leaves_the_record_of_a_session_kept_by_0_7_1_as_it_was()
 {
    let (mut machine, card) = PluginMachine::that_tells_marks().unwrap();
    machine.kept_anna_by_0_7_1(None, X, &card).unwrap();
    machine.is_invited_by(X);
    machine
        .persons_variables
        .push((Variable::MemberKey.name(), SECRET_DIGITS.into()));

    machine.told_at_the_start_of(SESSION, "resume").unwrap();

    assert_eq!(
        machine.record_of_the_session(SESSION),
        Some(record_by_0_7_1(None, X))
    );
}

#[test]
fn a_new_line_decision_3_beside_a_line_of_another_network_a_session_gets_neither_its_name_nor_its_card_from_a_program_that_shows_no_mark_any_more()
 {
    let (mut machine, card) = PluginMachine::that_tells_marks().unwrap();
    machine.is_invited_by(X);
    machine.joined_with_card(SESSION, OWN_NAME, &card).unwrap();
    machine.shows_no_mark_any_more().unwrap();
    machine.is_invited_by(Y);

    let given = machine.arguments_of_the_server_of(SESSION).unwrap();

    assert_eq!(given, started_as(None, None, ELSEWHERE));
}

/// Notes each time it is asked for a mark, and whether a key was handed to it, and does as the program that tells each invitation's network.
fn estafette_that_notes_when_it_is_asked_for_a_mark() -> String {
    ESTAFETTE_THAT_TELLS_ITS_NETWORK.replacen(
        "#!/bin/sh\n",
        "#!/bin/sh\n[ \"$*\" != show-network-mark ] || echo \"asked${ESTAFETTE_KEY+ with a key}\" >>\"$HOME/marks-asked\"\n",
        1,
    )
}

#[test]
fn a_new_line_decision_6_the_mark_is_asked_for_once_a_run_without_the_key_and_never_without_an_invitation()
 {
    for (invitation, asked) in [(Some(X), "asked\n"), (None, "")] {
        let (mut machine, _) = PluginMachine::that_tells_marks().unwrap();
        install_program(
            &machine.fixture,
            ESTAFETTE_PROGRAM,
            &estafette_that_notes_when_it_is_asked_for_a_mark(),
        )
        .unwrap();
        machine.persons_variables = invitation
            .map(|line| (INVITATION_VARIABLE, line.text.into()))
            .into_iter()
            .chain([(Variable::MemberKey.name(), SECRET_DIGITS.into())])
            .collect();
        let note = machine.home().join("marks-asked");
        let asked_in = |moment: &str, act: &dyn Fn() -> io::Result<String>| {
            fs::write(&note, "").unwrap();
            act().unwrap();
            assert_eq!(
                fs::read_to_string(&note).unwrap(),
                asked,
                "{moment}, {invitation:?}"
            );
        };

        asked_in("a start of the server", &|| {
            machine.all_arguments_of_the_server_of(SESSION)
        });
        asked_in("a join", &|| machine.joined_as(SESSION, OWN_NAME));
        asked_in("a resume", &|| {
            machine.told_at_the_start_of(SESSION, "resume")
        });
        asked_in("a compaction", &|| {
            machine.told_at_the_start_of(SESSION, "compact")
        });
        asked_in("a leaving", &|| {
            machine.told_at_the_end_of(SESSION, "resume")
        });
    }
}

/// With the real programs: ben joined by an invitation with a handed key, its network got another host, and he is himself again beside the invitation that its keeper prints since.
#[test]
fn a_new_line_point_1_ben_is_himself_again_beside_the_invitation_that_the_real_keeper_prints_anew()
{
    const DOMAIN_OF_ANOTHER_HOST: &str = "another-relay.estafette.invalid";
    let owner = Fixture::new().unwrap();
    let invitation_with_a_host_at = |domain: &str| {
        owner
            .type_to_the_keeper(&["network", "prepare-host", NETWORK, domain])
            .unwrap();
        owner
            .type_to_the_keeper(&["network", "show-invitation", NETWORK])
            .unwrap()
            .trim_end()
            .to_owned()
    };
    owner
        .type_to_the_keeper(&["network", "create", NETWORK])
        .unwrap();
    let joined_by = invitation_with_a_host_at(DOMAIN_LEADING_NOWHERE);
    let printed_anew = invitation_with_a_host_at(DOMAIN_OF_ANOTHER_HOST);
    assert!(joined_by != printed_anew, "both lines are one");
    let mut machine = PluginMachine::with_the_built_program().unwrap();
    let card = machine.standing_card(ANNAS_CARD_PATH).unwrap();
    let key = machine.made_key().unwrap();
    machine.hands_the_key(Some(&key));
    machine
        .persons_variables
        .push((INVITATION_VARIABLE, joined_by.into()));
    machine
        .joins(SESSION, &json!({"name": BENS_NAME, "card": card}))
        .unwrap();
    machine.hands_the_key(Some(&key));
    machine
        .persons_variables
        .push((INVITATION_VARIABLE, printed_anew.into()));

    let seen = machine.taken_up(SESSION).unwrap();

    assert_eq!(seen.words, server_words(BENS_NAME, Some(&card)));
    assert_eq!(seen.who_is_here["you"], BENS_NAME, "{}", seen.who_is_here);
    assert_eq!(seen.told, "");
}
