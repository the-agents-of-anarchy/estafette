//! What a person hands the commands after `network` by the variables: the invitation in place of the network's file, and the line of the owner key in place of its file.

use std::os::unix::fs::symlink;

use super::*;
use crate::home::STARTED_AGAIN;

const OWNER_KEY_VARIABLE: &str = "ESTAFETTE_OWNER_KEY";
/// The words that prepare a host of the network `office`.
const PREPARES_A_HOST: [&str; 3] = ["prepare-host", "office", DOMAIN];
/// What ends each refusal of an invitation in the variable.
const FROM_A_FILE: &str = "`ESTAFETTE_INVITATION=\"$(cat <file>)\"` before the command puts it there from a file that only you can read; https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#add-a-second-machine shows how to bring one here";
const NO_OWNER_KEY: &str = "ESTAFETTE_OWNER_KEY holds no owner key: copy the whole line again that `estafette-keeper network show-owner-key office` prints, `estafette-owner-1:` and 64 lowercase hexadecimal characters. `ESTAFETTE_OWNER_KEY=\"$(cat <file>)\"` before the command puts it there from a file that only you can read; https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#prepare-a-host-on-another-machine shows how to bring one here. A server that is running already has to be started again for it.";
const OWNER_KEY_OF_ANOTHER: &str = "ESTAFETTE_OWNER_KEY is not the owner key of the network `office` here, so no session accepts a host that it certifies: prepare the host where the network was made";
const OF_ANOTHER_SECRET_OR_OWNER: &str = "network office already stands here with another secret or owner than the invitation in ESTAFETTE_INVITATION, so nothing was written. To use it as it is, unset ESTAFETTE_INVITATION and give the command the name office. To put the invited one in its place, end its sessions, and its host if one runs here, and move office.toml, and office.owner.key if it is there, out of `<home>/.config/estafette/networks`. Keep the owner key: without it that network never gets another host";
/// What is told beside the line of a host that no file here names.
const RECORDED_NOWHERE: &str = ". Nothing here records this host, so the same command prints another line, and a second line for one domain makes a second host that takes the first one's members. Once it serves, run `estafette-keeper network add-host office '<host address line>'` where the network was made, with the line that this host prints at its start, and then print the invitation there, since the one from before does not name this host";

/// The refusal of what is no invitation, for the reason.
fn no_invitation(reason: &str) -> String {
    format!(
        "ESTAFETTE_INVITATION holds no invitation: {reason}; put the whole line there that `estafette-keeper network show-invitation <network>` prints where the network was made. {FROM_A_FILE}. {STARTED_AGAIN}"
    )
}

/// The refusal of an invitation that no machine prints, for the reason.
fn unusable_invitation(reason: &str) -> String {
    format!(
        "ESTAFETTE_INVITATION: {reason}; hand over an invitation that `estafette-keeper network show-invitation <network>` prints where the network was made. {FROM_A_FILE}. {STARTED_AGAIN}"
    )
}

/// The refusal of an invitation to another network than the one that the command names.
fn invited_to_another(named: &str, invited: &str) -> String {
    format!(
        "the invitation in ESTAFETTE_INVITATION is of another network than {named}: give the command the name {invited}, or put into ESTAFETTE_INVITATION the one that `estafette-keeper network show-invitation {named}` prints, or unset ESTAFETTE_INVITATION. {FROM_A_FILE}. {STARTED_AGAIN}"
    )
}

impl Office {
    /// A home that keeps nothing, handed both lines.
    fn handed_to_nobody(&self) -> Home {
        self.handed_to(Standing::Nothing.home())
    }

    /// The home, handed both lines.
    fn handed_to(&self, home: Home) -> Home {
        home.with_variable(INVITATION_VARIABLE, &self.invitation)
            .and_variable(OWNER_KEY_VARIABLE, &self.owner_key)
    }

    /// The home of a member, which joined the network by its invitation.
    fn joined(&self) -> Home {
        let member = Standing::Nothing.home();
        line_printed(&member.typed(&["join", &self.invitation]));
        member
    }

    /// The digits of its owner key.
    fn owner_digits(&self) -> &str {
        self.owner_key.strip_prefix("estafette-owner-1:").unwrap()
    }

    /// Requires that the home, handed what it is, prepares a host of this network and tells this beside its line.
    #[track_caller]
    fn assert_prepares_a_host_in(&self, home: &Home, line_told: &str) {
        assert_prepares_a_host(
            home,
            "office",
            (&self.network, &[Self::host()]),
            self.owner_digits(),
            line_told,
        );
    }
}

#[test]
fn both_lines_prepare_a_host_on_a_machine_that_keeps_nothing_and_leave_nothing_there() {
    let office = Office::made_elsewhere();
    let told_beside = prepared_a_host_of("office") + RECORDED_NOWHERE;
    let [between_blanks, ended_by_a_line_end] = [0, 1].map(|way| {
        Standing::Nothing
            .home()
            .with_variable(INVITATION_VARIABLE, &pasted(&office.invitation)[way])
            .and_variable(OWNER_KEY_VARIABLE, &pasted(&office.owner_key)[way])
    });
    for home in [
        office.handed_to_nobody(),
        between_blanks,
        ended_by_a_line_end,
    ] {
        office.assert_prepares_a_host_in(&home, &told_beside);
    }
}

#[test]
fn lines_that_say_what_the_files_say_or_stand_for_a_missing_one_add_the_host_to_the_file() {
    let office = Office::made_elsewhere();
    let member_with_the_file_of_the_owner_key = office.joined();
    fs::write(
        member_with_the_file_of_the_owner_key.owner_key_file("office"),
        format!("{}\n", office.owner_digits()),
    )
    .unwrap();
    let key_alone = office
        .joined()
        .with_variable(OWNER_KEY_VARIABLE, &office.owner_key);
    for home in [
        office.handed_to(member_with_the_file_of_the_owner_key),
        office.handed_to(office.joined()),
        key_alone,
    ] {
        office.assert_prepares_a_host_in(&home, &prepared_a_host_of("office"));
    }
}

#[test]
fn a_line_that_is_missing_or_blank_is_named_by_the_variable_that_stands_for_its_file() {
    let office = Office::made_elsewhere();
    for blank in ["", " \n"] {
        let without_the_key = Standing::Nothing
            .home()
            .with_variable(INVITATION_VARIABLE, &office.invitation)
            .and_variable(OWNER_KEY_VARIABLE, blank);
        let without_the_network = Standing::Nothing
            .home()
            .with_variable(INVITATION_VARIABLE, blank)
            .and_variable(OWNER_KEY_VARIABLE, &office.owner_key);

        for (home, line) in [
            (without_the_key, no_owner_key_file("office")),
            (without_the_network, no_configuration_file("office")),
        ] {
            assert_refused(
                &home,
                &PREPARES_A_HOST,
                NOT_DONE,
                &line,
                NewDirectories::NoDirectory,
            );
        }
    }
}

/// A text that is no invitation anyone can join by, with what is told of it where it is typed and where the variable holds it.
struct Unusable {
    text: String,
    /// What `join` tells, and whether its words are not understood or it is refused.
    typed: (i32, &'static str),
    handed: String,
}

const NOT_ITS_PREFIX: &str = "the text must start with `estafette-invite-1:`";
const DAMAGED: &str = "the text is cut short or damaged";
const DAMAGED_WHERE_TYPED: &str = "the text is cut short or damaged: copy the whole line again";
const OF_ANOTHER_VERSION_WHERE_TYPED: &str = "the text is of another version of estafette: use the version that printed it, or an invitation that this one prints";

/// The texts that hold the secret of the network and that nobody can join by.
fn unusable_texts_of(office: &Office) -> Vec<Unusable> {
    let line = office.invitation.as_str();
    let digits = line.strip_prefix(INVITATION_PREFIX).unwrap();
    let cut_by = |count: usize| line.split_at(line.len().checked_sub(count).unwrap()).0;
    let without_its_prefix = [
        digits.to_owned(),
        format!("estafette-host-1:{digits}"),
        office.network.secret.clone(),
        line.to_uppercase(),
    ]
    .map(|text| Unusable {
        text,
        typed: (MISUSED, NOT_ITS_PREFIX),
        handed: no_invitation(NOT_ITS_PREFIX),
    });
    let damaged = [
        format!("{INVITATION_PREFIX}{}", office.network.secret),
        format!("{INVITATION_PREFIX}{}", digits.to_uppercase()),
        cut_by(1).to_owned(),
        cut_by(2).to_owned(),
        office.invitation_cut_short().to_owned(),
        line.replacen(':', ":\n", 1),
        format!("{line}00"),
        format!("{line}{}", line.strip_prefix(cut_by(2)).unwrap()),
    ]
    .map(|text| Unusable {
        text,
        typed: (MISUSED, DAMAGED_WHERE_TYPED),
        handed: no_invitation(DAMAGED),
    });
    let of_another_version = [of_another_version(line), line.replacen("-1:01", "-1:09", 1)].map(
        |text| Unusable {
            text,
            typed: (MISUSED, OF_ANOTHER_VERSION_WHERE_TYPED),
            handed: format!("ESTAFETTE_INVITATION holds an invitation of another version of estafette: use the version that printed it, or an invitation that this one prints. {FROM_A_FILE}. {STARTED_AGAIN}"),
        },
    );
    let printed_by_no_machine = [
        (
            office.network.invitation("Not A Name", &[Office::host()]),
            NO_NAME_OF_A_NETWORK,
            NO_NAME_OF_A_NETWORK,
        ),
        (
            office.invitation_at("http://attic.example/"),
            NO_HTTPS_RELAY,
            NO_HTTPS_RELAY_OF_THE_VARIABLE,
        ),
        (
            office.invitation_at("httqs://attic.example/"),
            NO_HTTPS_RELAY,
            NO_HTTPS_RELAY_OF_THE_VARIABLE,
        ),
        (
            office.invitation_with_a_host_of_no_key(),
            NO_KEY_OF_A_HOST,
            NO_KEY_OF_A_HOST,
        ),
        (
            office.invitation_with_an_owner_of_no_key(),
            NO_KEY_OF_THE_OWNER,
            NO_KEY_OF_THE_OWNER,
        ),
    ]
    .map(|(text, typed, handed)| Unusable {
        text,
        typed: (NOT_DONE, typed),
        handed: unusable_invitation(handed),
    });
    let without_a_host = Unusable {
        text: office.network.invitation("office", &[]),
        typed: (MISUSED, "an invitation names at least one host"),
        handed: format!(
            "the invitation in ESTAFETTE_INVITATION names no host, and sessions that share no machine meet through a host alone: where the network was made, make one with `estafette-keeper network prepare-host <network> '<domain>'`, and hand over the invitation it has then. {FROM_A_FILE}. {STARTED_AGAIN}"
        ),
    };
    without_its_prefix
        .into_iter()
        .chain(damaged)
        .chain(of_another_version)
        .chain(printed_by_no_machine)
        .chain([without_a_host])
        .collect()
}

/// The same of an invitation in the variable, which the sentence names before it.
const NO_HTTPS_RELAY_OF_THE_VARIABLE: &str =
    "the host relay of entry 1 in hosts must be an https URL of at most 128 bytes";
const NO_KEY_OF_THE_OWNER: &str = "the invitation's owner is not an Ed25519 public key";

#[test]
fn a_text_that_is_no_invitation_is_refused_where_it_is_typed_and_makes_nothing() {
    let office = Office::made_elsewhere();
    for Unusable { text, typed, .. } in unusable_texts_of(&office) {
        let (status, reason) = typed;
        if status == NOT_DONE {
            assert_refused(
                &Standing::Nothing.home(),
                &["join", &text],
                NOT_DONE,
                reason,
                NewDirectories::NoDirectory,
            );
        } else {
            let error = format!(
                "invalid value '<an argument which may hold a secret, not shown>' for '<INVITATION>': {reason}"
            );
            assert_not_understood(&["join", &text], &error);
        }
    }
}

#[test]
fn a_text_that_is_no_invitation_is_refused_by_the_variable_that_holds_it_whatever_stands_here() {
    let office = Office::made_elsewhere();
    let member = office.joined();
    let no_text_at_all = Unusable {
        text: "no invitation".to_owned(),
        typed: (MISUSED, NOT_ITS_PREFIX),
        handed: no_invitation(NOT_ITS_PREFIX),
    };
    for Unusable { text, handed, .. } in unusable_texts_of(&office)
        .into_iter()
        .chain([no_text_at_all])
    {
        for home in [Standing::Nothing.home(), member.twin()] {
            let home = home
                .with_variable(INVITATION_VARIABLE, &text)
                .and_variable(OWNER_KEY_VARIABLE, &office.owner_key);

            assert_refused(
                &home,
                &PREPARES_A_HOST,
                MISUSED,
                &handed,
                NewDirectories::NoDirectory,
            );
        }
    }
}

#[test]
fn an_invitation_to_another_network_than_the_one_named_or_kept_prepares_no_host_of_it() {
    let office = Office::made_elsewhere();
    let another = Office::made_elsewhere().network;
    let of_another_secret = Network {
        secret: another.secret,
        ..office.network.clone()
    };
    let of_another_owner = Network {
        owner: another.owner,
        ..office.network.clone()
    };
    let to_attic = office.network.invitation("attic", &[Office::host()]);
    for network in [of_another_secret, of_another_owner] {
        let invitation = network.invitation("office", &[Office::host()]);
        let home = office
            .joined()
            .with_variable(INVITATION_VARIABLE, &invitation)
            .and_variable(OWNER_KEY_VARIABLE, &office.owner_key);

        assert_refused(
            &home,
            &PREPARES_A_HOST,
            NOT_DONE,
            &format!("{OF_ANOTHER_SECRET_OR_OWNER}. {STARTED_AGAIN}"),
            NewDirectories::NoDirectory,
        );
    }
    for home in [Standing::Nothing.home(), office.joined()] {
        let home = home.with_variable(INVITATION_VARIABLE, &to_attic);
        let line = invited_to_another("office", "attic");
        assert_refused(
            &home,
            &PREPARES_A_HOST,
            MISUSED,
            &line,
            NewDirectories::NoDirectory,
        );
    }
    assert_refused(
        &office.handed_to_nobody(),
        &["prepare-host", "local", DOMAIN],
        MISUSED,
        &invited_to_another("local", "office"),
        NewDirectories::NoDirectory,
    );
}

#[test]
fn a_line_that_is_not_the_owner_key_is_refused_by_its_variable_and_not_repeated() {
    let office = Office::made_elsewhere();
    let of_another = Office::made_elsewhere().owner_key;
    let digits = office.owner_digits();
    for (line, status, told) in [
        ("no key", MISUSED, NO_OWNER_KEY),
        (digits, MISUSED, NO_OWNER_KEY),
        (
            office.owner_key.split_at(office.owner_key.len() - 1).0,
            MISUSED,
            NO_OWNER_KEY,
        ),
        (
            &format!("estafette-owner-1:{}", digits.to_uppercase()),
            MISUSED,
            NO_OWNER_KEY,
        ),
        (&office.invitation, MISUSED, NO_OWNER_KEY),
        (&of_another, NOT_DONE, OWNER_KEY_OF_ANOTHER),
    ] {
        let home = Standing::Nothing
            .home()
            .with_variable(INVITATION_VARIABLE, &office.invitation)
            .and_variable(OWNER_KEY_VARIABLE, line);

        assert_refused(
            &home,
            &PREPARES_A_HOST,
            status,
            told,
            NewDirectories::NoDirectory,
        );
    }

    let home = Standing::Local
        .home()
        .with_variable(OWNER_KEY_VARIABLE, &of_another);
    assert_refused(
        &home,
        &["prepare-host", "local", DOMAIN],
        NOT_DONE,
        "ESTAFETTE_OWNER_KEY holds another key than <home>/.config/estafette/networks/local.owner.key: unset ESTAFETTE_OWNER_KEY, since the file wins; nothing was written. A server that is running already has to be started again for it.",
        NewDirectories::NoDirectory,
    );
}

#[test]
fn an_owner_key_file_that_is_a_link_to_nothing_is_refused_though_the_variable_holds_the_key() {
    let office = Office::made_elsewhere();
    let home = office.handed_to(office.joined());
    symlink("nowhere", home.owner_key_file("office")).unwrap();

    assert_refused(
        &home,
        &PREPARES_A_HOST,
        NOT_DONE,
        "<home>/.config/estafette/networks/office.owner.key is a link to a file that is not there: put that file back, or move the link to another place",
        NewDirectories::NoDirectory,
    );
}

#[test]
fn the_relay_that_the_handed_invitation_names_gets_no_second_host() {
    let office = Office::made_elsewhere();

    assert_refused(
        &office.handed_to_nobody(),
        &["prepare-host", "office", "attic.example"],
        NOT_DONE,
        &relay_named_already("office", "https://attic.example/"),
        NewDirectories::NoDirectory,
    );
}

#[test]
fn a_line_that_nobody_reads_leaves_nothing_on_a_machine_that_keeps_nothing() {
    let home = Office::made_elsewhere().handed_to_nobody();
    let stood = Stood::in_home(&home);

    let unread = home.typed_to_no_reader(&PREPARES_A_HOST);

    assert_refused_as(
        &home,
        &stood,
        &unread,
        NOT_DONE,
        SETUP_LINE_UNWRITTEN,
        NewDirectories::NoDirectory,
        "unread",
    );
}

#[test]
fn a_variable_that_no_command_after_network_can_use_is_refused_and_one_for_the_verbs_passed_over() {
    const NO_HOME: &str = "XDG_CONFIG_HOME and HOME are both unset or empty: set one of them. A server that is running already has to be started again for it.";
    const CARDS_AT_AN_INVITATION: &str = "ESTAFETTE_CARDS_DIR holds an invitation where a path belongs, so it is not shown and nothing was done; take it out, and hand it over through ESTAFETTE_INVITATION. A server that is running already has to be started again for it.";
    for (variable, value, status, line) in [
        (
            CARDS_VARIABLE,
            LINE_WITH_A_SECRET,
            MISUSED,
            CARDS_AT_AN_INVITATION,
        ),
        ("HOME", "", NOT_DONE, NO_HOME),
    ] {
        let home = Standing::Nothing.home().with_variable(variable, value);

        assert_refused(
            &home,
            &["create", "local"],
            status,
            line,
            NewDirectories::NoDirectory,
        );
    }

    let home = Standing::Nothing
        .home()
        .with_variable(NETWORK_VARIABLE, "An Office");
    let made = home.typed(&["create", "local"]);
    assert_eq!(made.status.code(), Some(0), "{}", told(&made));
    assert!(home.network_file("local").exists());
}
