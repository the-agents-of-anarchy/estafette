//! What an agent reads of a join that the keeper of this repository refuses: the keeper's sentence alone, points 3 and 7 of the specification "estafette keeps no file of who anybody is".

use std::fs::File;

use super::*;

/// The key file of the member anna, from the keeper's home.
const KEY_OF_ANNA: &str = ".local/share/estafette/cards/local/anna.key";
const LOOSE_FILE_MODE: u32 = 0o644;

#[test]
fn is_told_of_a_name_not_kept_of_one_kept_already_and_of_one_held() {
    let home = Home::empty("words");
    let mut anna = home.session("anna", &[NO_DEBUG]);
    anna.take_a_new_card_as("anna");
    let mut other = home.session("other", &[NO_DEBUG]);

    let not_kept = other.call("join", &json!({"name": "ana"}));
    let kept_already = other.call("join", &json!({"name": "anna", "new": true}));
    let held = other.call("join", &json!({"name": "anna"}));

    assert_eq!(
        not_kept,
        failure(
            "name_unknown",
            "No member named `ana` is kept. Near it is: anna. If ana was a member before, tell your user, and do not join as ana. If the name is new, call `join` again with `new: true`."
        )
    );
    assert_eq!(
        kept_already,
        failure(
            "card_not_created",
            "A member named anna is kept already. If that is you, call `join` without `new`; if not, choose another name."
        )
    );
    assert_eq!(held, failure("name_in_use", NAME_IN_USE));
}

#[test]
fn is_told_to_tell_its_user_of_a_member_whose_key_cannot_be_used() {
    let home = Home::empty("unusable");
    let mut anna = home.session("maker", &[NO_DEBUG]);
    anna.take_a_new_card_as("anna");
    home.assert_free_within_a_second_of("anna", || anna.child.kill().unwrap());
    fs::set_permissions(
        home.of_the_keeper().join(KEY_OF_ANNA),
        Permissions::from_mode(LOOSE_FILE_MODE),
    )
    .unwrap();
    let mut session = home.session("anna", &[NO_DEBUG]);

    let refused = session.call("join", &json!({"name": "anna"}));
    let diagnosed = home.typed_to_the_keeper(&["doctor"]);

    let named_fault = format!(
        "run `chmod 600 '{}'`",
        home.of_the_keeper().join(KEY_OF_ANNA).display()
    );
    assert!(
        String::from_utf8(diagnosed.stdout)
            .unwrap()
            .contains(&named_fault),
        "{named_fault}"
    );
    assert_eq!(
        refused,
        failure(
            "name_unknown",
            "What is kept under that name cannot be used. Tell your user: `estafette-keeper doctor` names the fault."
        )
    );
}

#[test]
fn is_told_that_a_key_held_without_its_member_is_let_go_by_itself() {
    let home = Home::empty("held-alone");
    home.session("maker", &[NO_DEBUG]).take_a_new_card_as("ben");
    let key_of_anna = home.of_the_keeper().join(KEY_OF_ANNA);
    fs::write(&key_of_anna, "no key").unwrap();
    let held = File::open(&key_of_anna).unwrap();
    held.lock().unwrap();

    let told = [
        home.session("through-the-keeper", &[NO_DEBUG]),
        home.session_past_the_stand_in("past-the-stand-in"),
    ]
    .map(|mut session| session.call("join", &json!({"name": "anna", "new": true})));

    assert_eq!(
        told,
        std::array::from_fn(|_| failure(
            "name_in_use",
            "No member named anna was made, since another running session holds its key. Try again shortly."
        ))
    );
}

/// How the refusal of a join as anna starts where only a person can end its cause.
pub(super) const KEPT_FROM_ANNA: &str =
    "No member named anna can be found or made until a person mends this: ";

/// What a session tells its person to mend, by the refusal it reads whether it asks for a member that is kept or for a new one.
fn told_for_a_person_to_mend(session: &mut Session) -> String {
    let [kept, new] = [
        json!({"name": "anna"}),
        json!({"name": "anna", "new": true}),
    ]
    .map(|arguments| session.call("join", &arguments));

    assert_eq!(kept["code"], json!("name_unknown"), "{kept}");
    assert_eq!(new["code"], json!("card_not_created"), "{new}");
    assert_eq!(kept["message"], new["message"]);
    kept["message"]
        .as_str()
        .unwrap()
        .strip_prefix(KEPT_FROM_ANNA)
        .and_then(|told| told.strip_suffix('.'))
        .unwrap_or_else(|| panic!("{kept}"))
        .to_owned()
}

/// A home whose sessions are given a network that its keeper does not find when it is asked for a key.
fn home_with_a_network_not_kept(tag: &str) -> Home {
    let (network, _owner) = network_without_a_host();
    Home::empty(tag).with_network(&network)
}

/// Has a person type the command to the keeper of the home, which does it.
fn assert_the_keeper_does(home: &Home, arguments: &[&str]) {
    let ended = home.typed_to_the_keeper(arguments);
    assert!(ended.status.success(), "{:?}", ended.status);
}

#[test]
fn joins_once_a_person_opened_the_directory_it_told_of_wherever_the_way_to_the_networks_is_closed()
{
    for named in [None, Some("office")] {
        for (closed, alone) in [
            (".config", ""),
            (".config/estafette", ""),
            (".config/estafette/networks", " alone"),
        ] {
            let mut home = home_with_a_network_not_kept("networks-closed");
            if let Some(network) = named {
                assert_the_keeper_does(&home, &["network", "create", network]);
                home = home.with_variable(NETWORK_VARIABLE, network);
            }
            let home = home.with_closed(&format!("keeper/{closed}"));
            let mut session = home.session("anna", &[NO_DEBUG]);

            let told = told_for_a_person_to_mend(&mut session);
            let directory = home.of_the_keeper().join(closed);
            fs::set_permissions(&directory, Permissions::from_mode(PRIVATE_DIRECTORY_MODE))
                .unwrap();

            let withheld = if named.is_some() {
                directory.clone()
            } else {
                home.of_the_keeper().join(NETWORKS_FROM_HOME)
            };
            assert_eq!(
                told,
                format!(
                    "{}: Permission denied (os error 13); open {} to the user of this session{alone}",
                    withheld.display(),
                    directory.display()
                )
            );
            session.take_a_new_card_as("anna");
        }
    }
}

/// What keeps the network of the keeper from its session, and what a person does about it.
struct NetworkKeptAway {
    /// The networks that stand at the keeper.
    standing: &'static [&'static str],
    /// What is closed, from the keeper's home, with its mode then and the one by which a person opens it.
    closed: &'static str,
    closed_mode: u32,
    opened_mode: u32,
    /// The refusal, with `<home>` for the keeper's home.
    told: &'static str,
}

#[test]
fn joins_once_a_person_did_what_it_told_of_the_network_that_its_keeper_could_not_give() {
    const UNWRITABLE_DIRECTORY_MODE: u32 = 0o500;
    const CLOSED_FILE_MODE: u32 = 0o000;
    const PRIVATE_FILE_MODE: u32 = 0o600;
    for NetworkKeptAway {
        standing,
        closed,
        closed_mode,
        opened_mode,
        told,
    } in [
        NetworkKeptAway {
            standing: &[],
            closed: ".config",
            closed_mode: UNWRITABLE_DIRECTORY_MODE,
            opened_mode: PRIVATE_DIRECTORY_MODE,
            told: "cannot create <home>/.config/estafette: Permission denied (os error 13); let the user of this session write in <home>/.config",
        },
        NetworkKeptAway {
            standing: &[],
            closed: ".config",
            closed_mode: CLOSED_DIRECTORY_MODE,
            opened_mode: PRIVATE_DIRECTORY_MODE,
            told: "<home>/.config/estafette/networks: Permission denied (os error 13); open <home>/.config to the user of this session",
        },
        NetworkKeptAway {
            standing: &[LOCAL_NETWORK],
            closed: ".config/estafette/networks/local.toml",
            closed_mode: CLOSED_FILE_MODE,
            opened_mode: PRIVATE_FILE_MODE,
            told: "<home>/.config/estafette/networks/local.toml: Permission denied (os error 13); open <home>/.config/estafette/networks/local.toml to the user of this session alone",
        },
    ] {
        let home = Home::empty("network-kept-away").with_closed("keeper/.config");
        let set_mode = |path: &str, mode| {
            fs::set_permissions(
                home.of_the_keeper().join(path),
                Permissions::from_mode(mode),
            )
            .unwrap();
        };
        set_mode(".config", PRIVATE_DIRECTORY_MODE);
        for network in standing {
            assert_the_keeper_does(&home, &["network", "create", network]);
        }
        set_mode(closed, closed_mode);
        let mut session = home.session_past_the_stand_in("anna");

        let refused = [
            ("join", json!({"name": "anna"})),
            ("join", json!({"name": "anna", "new": true})),
            ("peers", json!({})),
        ]
        .map(|(tool, arguments)| session.call(tool, &arguments));
        set_mode(closed, opened_mode);

        let told = told.replace("<home>", home.of_the_keeper().to_str().unwrap());
        assert_eq!(
            refused,
            std::array::from_fn(|_| failure("keeper_failed", &told))
        );
        session.take_a_new_card_as("anna");
    }
}

#[test]
fn is_told_the_cause_alone_where_no_directory_is_closed_on_the_way_to_the_networks() {
    const NOT_A_DIRECTORY: &str = "Not a directory (os error 20)";
    for (named, withheld) in [(None, ""), (Some("office"), "/office.toml")] {
        let mut home = home_with_a_network_not_kept("networks-a-file");
        if let Some(network) = named {
            home = home.with_variable(NETWORK_VARIABLE, network);
        }
        let networks = home.of_the_keeper().join(NETWORKS_FROM_HOME);
        for made in [
            networks.parent().unwrap().parent().unwrap(),
            networks.parent().unwrap(),
        ] {
            fs::create_dir(made).unwrap();
            fs::set_permissions(made, Permissions::from_mode(PRIVATE_DIRECTORY_MODE)).unwrap();
        }
        fs::write(&networks, "a file where the directory belongs").unwrap();

        let told = told_for_a_person_to_mend(&mut home.session("anna", &[NO_DEBUG]));

        assert_eq!(
            told,
            format!("{}{withheld}: {NOT_A_DIRECTORY}", networks.display())
        );
    }
}

#[test]
fn joins_once_a_person_started_it_with_the_name_of_one_of_the_keepers_several_networks() {
    let home = home_with_a_network_not_kept("networks-several");
    for network in ["blue", "red"] {
        assert_the_keeper_does(&home, &["network", "create", network]);
    }

    let told = told_for_a_person_to_mend(&mut home.session("before", &[NO_DEBUG]));
    let home = home.with_variable(NETWORK_VARIABLE, "red");

    assert_eq!(
        told,
        "There are several networks here and none is named `local`: blue, red. Set ESTAFETTE_NETWORK to the name of the one to work on. A server that is running already has to be started again for it"
    );
    home.session("after", &[NO_DEBUG])
        .take_a_new_card_as("anna");
}

#[test]
fn joins_once_a_person_typed_either_command_that_it_told_of_a_network_that_is_not_kept() {
    let (missing, _owner) = network_without_a_host();
    let invitation = line_of_an_invitation_to(&missing);
    for typed in [
        ["network", "create", "invited"],
        ["network", "join", &invitation],
    ] {
        let home = home_with_a_network_not_kept("network-absent")
            .with_variable(NETWORK_VARIABLE, "invited");
        let mut session = home.session("anna", &[NO_DEBUG]);

        let told = told_for_a_person_to_mend(&mut session);
        assert_the_keeper_does(&home, &typed);

        assert_eq!(
            told,
            "there is no network invited here: `estafette-keeper network create invited` makes it, `estafette-keeper network join '<invitation>'` joins one"
        );
        session.take_a_new_card_as("anna");
    }
}
