//! The mark of the network in `ESTAFETTE_INVITATION` as `estafette show-network-mark` prints it, decision 2 of spec/a-new-line-to-the-same-network.md, through the shipped binary.

use super::handed_an_invitation::{invitation, line_of};
use super::*;
use estafette::crypto::NetworkSecret;
use estafette::wire::Invitation;

const SHOW_NETWORK_MARK: &str = "show-network-mark";
const SHOW_PEERS: &str = "show-peers";
const MARK_DIGITS: usize = 32;
const ANOTHER_SECRET: [u8; 32] = [9; 32];
/// A relay of a name that no server has, beside the one that the tests' invitation names.
const ANOTHER_RELAY: &str = "https://relay-two.invalid/";

/// The invitation with its one host at another key and another relay, as it is printed anew once its host has changed.
fn with_another_host(invitation: &Invitation) -> Invitation {
    Invitation {
        hosts: vec![HostAddr {
            v: Version::CURRENT,
            id: WirePublicKey::from(SecretKey::generate().public()),
            relay: WireRelayUrl::try_from(ANOTHER_RELAY.to_owned()).unwrap(),
        }],
        ..invitation.clone()
    }
}

impl Home {
    /// What the command prints beside the text in the variable, which it must take without a word on standard error, leaving nothing in this home.
    #[track_caller]
    fn mark_shown_of(self, text: &str) -> String {
        let home = self.handed(text);

        let shown = home.run(&[SHOW_NETWORK_MARK]);

        assert_eq!(shown.status.code(), Some(0), "{shown:?}");
        assert_eq!(shown.stderr, b"", "{shown:?}");
        assert_eq!(home.paths(), Vec::<PathBuf>::new());
        String::from_utf8(shown.stdout).unwrap()
    }
}

#[test]
fn is_one_for_two_lines_of_one_secret_with_unlike_hosts_and_another_for_another_secret_a_new_line_point_7()
 {
    let of_the_network = line_of(&invitation());
    let printed_anew = line_of(&with_another_host(&invitation()));
    let of_another_network = line_of(&Invitation {
        secret: NetworkSecret::from_bytes(ANOTHER_SECRET),
        ..invitation()
    });
    assert!(of_the_network != printed_anew, "the two lines are one");

    let mark = Home::empty("mark").mark_shown_of(&of_the_network);

    let digits = mark.strip_suffix('\n').unwrap();
    assert_eq!(digits.len(), MARK_DIGITS, "{mark:?}");
    assert!(
        digits
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')),
        "{mark:?}"
    );
    assert_eq!(Home::empty("mark-anew").mark_shown_of(&printed_anew), mark);
    assert_eq!(
        Home::empty("mark-blanks").mark_shown_of(&format!(" \t{of_the_network}\n\n")),
        mark,
        "blanks around the line"
    );
    assert_ne!(
        Home::empty("mark-another").mark_shown_of(&of_another_network),
        mark
    );
}

#[test]
fn is_refused_without_a_line_and_with_a_damaged_one_as_show_peers_refuses_and_no_file_is_made_a_new_line_point_10()
 {
    let line = line_of(&invitation());
    let (cut_short, _rest) = line.split_at(line.len() / 2);
    for (case, text) in [
        ("cut short", cut_short),
        ("no invitation", "come in, all of you"),
        ("blanks alone", " \n"),
        ("empty", ""),
    ] {
        let home = Home::empty("mark-refused").handed(text);

        let refused = home.run(&[SHOW_NETWORK_MARK]);

        assert_eq!(home.paths(), Vec::<PathBuf>::new(), "{case}");
        assert_eq!(refused.stdout, b"", "{case}");
        let by_show_peers = home.run(&[SHOW_PEERS, NO_DEBUG]);
        assert_eq!(
            refused.status.code(),
            by_show_peers.status.code(),
            "{case}: {refused:?}"
        );
        let told = String::from_utf8(refused.stderr).unwrap();
        let told_by_show_peers = String::from_utf8(by_show_peers.stderr).unwrap();
        if text.trim().is_empty() {
            assert_eq!(told, format!("{NO_NETWORK_HANDED_OVER}\n"), "{case}");
            assert!(
                told_by_show_peers.starts_with(told.trim_end()),
                "{case}: {told_by_show_peers}"
            );
        } else {
            assert_eq!(told, told_by_show_peers, "{case}");
        }
    }
}

#[test]
fn is_said_in_its_help_to_be_what_a_network_is_known_by_and_to_tell_that_two_machines_are_in_one_a_new_line_decision_2()
 {
    let home = Home::empty("mark-help");

    let help = String::from_utf8(home.run(&[SHOW_NETWORK_MARK, "--help"]).stdout).unwrap();

    let words = help.split_whitespace().collect::<Vec<_>>().join(" ");
    for told in [
        "by which a program knows that two invitations lead to one network",
        "whoever sees it on two machines knows that both are in one network",
        "Usage: estafette show-network-mark",
    ] {
        assert!(words.contains(told), "{told}: {help}");
    }
}
