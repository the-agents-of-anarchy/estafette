//! A host that is gone for good, decisions 2 to 4 of spec/a-host-is-given-up.md: taken out by its domain, kept out at its domain whatever is handed over later, and back by a person's word alone.

use super::*;

/// What is told of every host that was taken out of the network `local`.
const STILL_NAMED: &str = "network local: each session and each host of it that runs now goes on asking the host that was taken out until it is started again, and a host whose setup line names it asks at every start\nnetwork local: an invitation printed before now still names the host that was taken out; `estafette-keeper network show-invitation local` prints one without it\n";

/// The file of the hosts taken out of the network.
fn list_of(home: &Home, network: &str) -> PathBuf {
    home.network_file(network).with_extension("removed-hosts")
}

/// The line by which that file names the host.
fn line_of(host: &HostKept) -> String {
    let domain = host
        .relay
        .trim_start_matches("https://")
        .trim_end_matches('/');
    format!("{} {domain}\n", host.id)
}

/// A home whose network `local` names a host in the cellar and one in the garden, with that network.
fn home_with_two_hosts() -> (Home, Network) {
    let home = Standing::LocalWithAHost.home();
    home.add_host(3, "garden");
    let network = Network::in_file(&home, "local");
    (home, network)
}

#[test]
fn a_host_taken_out_by_its_domain_stands_in_no_file_and_no_invitation_but_in_the_list_beside_them()
{
    let (home, network) = home_with_two_hosts();
    let garden = HostKept::of(3, "garden");
    let left = [
        (
            home.network_file("local"),
            network.text(std::slice::from_ref(&garden)),
        ),
        (list_of(&home, "local"), line_of(&HostKept::of(1, "cellar"))),
    ];

    assert_done(
        &home,
        &["remove-host", "local", "cellar.example"],
        "",
        STILL_NAMED,
        NewDirectories::NoDirectory,
        &left,
    );

    assert_done(
        &home,
        &["show-invitation", "local"],
        &(network.invitation("local", &[garden]) + "\n"),
        "",
        NewDirectories::NoDirectory,
        &[],
    );
}

/// Requires that the keeper keeps the text of a network that a session hands it, and says nothing.
#[track_caller]
fn assert_keeps(home: &Home, text: &str) {
    let ended = keeping(home, text);
    assert_eq!(told(&ended), "");
    assert_eq!(ended.status.code(), Some(0));
}

/// The end of the keeper that a session hands the text of its network.
fn keeping(home: &Home, text: &str) -> Output {
    let handed = home.root.join("handed");
    fs::write(&handed, text).unwrap();
    let keeper = home
        .command(Path::new(KEEPER), &["keep-network"])
        .stdin(fs::File::open(handed).unwrap())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_with_output_within(keeper, COMMAND_ENDS_WITHIN).unwrap()
}

/// Requires that the network `local` has these hosts in its file.
#[track_caller]
fn assert_names(home: &Home, network: &Network, hosts: &[HostKept], case: &str) {
    let text = fs::read_to_string(home.network_file("local")).unwrap();
    assert_says(&text, &network.text(hosts), case);
}

/// The home of `home_with_two_hosts`, whose host in the cellar was taken out.
fn home_without_the_cellar() -> (Home, Network) {
    let (home, network) = home_with_two_hosts();
    line_printed(&home.typed(&["remove-host", "local", "cellar.example"]));
    (home, network)
}

#[test]
fn a_host_taken_out_stays_out_at_its_domain_whatever_a_session_hands_over_and_comes_back_at_another()
 {
    let garden = HostKept::of(3, "garden");
    let heard_since = |relay| HostKept {
        heard: Some(HEARD_BY_A_FAST_CLOCK),
        ..HostKept::of(1, relay)
    };
    for the_file_is_gone in [false, true] {
        let (home, network) = home_without_the_cellar();
        let case = format!("the file is gone: {the_file_is_gone}");
        for (handed, kept) in [
            (HostKept::of(1, "cellar"), None),
            (heard_since("cellar"), None),
            (heard_since("shed"), Some(heard_since("shed"))),
        ] {
            if the_file_is_gone {
                fs::remove_file(home.network_file("local")).unwrap();
            }

            assert_keeps(&home, &network.text(&[handed, garden.clone()]));

            let hosts: Vec<_> = kept.into_iter().chain([garden.clone()]).collect();
            assert_names(&home, &network, &hosts, &case);
        }
    }
}

#[test]
fn a_host_taken_out_stays_out_at_its_domain_however_its_address_writes_that() {
    let garden = HostKept::of(3, "garden");
    for relay in [
        "https://cellar.example",
        "https://cellar.example./",
        "https://cellar.example:8443/",
    ] {
        let (home, network) = home_without_the_cellar();
        let written_otherwise = HostKept {
            relay: relay.to_owned(),
            ..HostKept::of(1, "cellar")
        };

        assert_keeps(&home, &network.text(&[written_otherwise, garden.clone()]));

        assert_names(&home, &network, std::slice::from_ref(&garden), relay);
    }
}

#[test]
fn a_host_is_taken_out_by_whatever_domain_its_address_has_and_its_list_is_read_again() {
    let of_the_longest_relay = format!("{}.{}", "a".repeat(59), "b".repeat(60));
    let garden = HostKept::of(3, "garden");
    for (domain, typed) in [
        (of_the_longest_relay.as_str(), of_the_longest_relay.as_str()),
        ("203.0.113.5", "203.0.113.5"),
        ("cellar.example.", "cellar.example"),
        ("cellar.example", "cellar.example."),
        ("cellar.example", "Cellar.Example"),
    ] {
        let (home, network) = home_with_two_hosts();
        let gone = HostKept {
            relay: format!("https://{domain}"),
            ..HostKept::of(1, "cellar")
        };
        let text = network.text(&[gone, garden.clone()]);
        fs::write(home.network_file("local"), text).unwrap();

        let ended = home.typed(&["remove-host", "local", typed]);

        assert_eq!(told(&ended), STILL_NAMED, "{typed}");
        assert_done(
            &home,
            &["show-invitation", "local"],
            &(network.invitation("local", std::slice::from_ref(&garden)) + "\n"),
            "",
            NewDirectories::NoDirectory,
            &[],
        );
    }
}

/// The entry of a host in the garden that a session learned and that nobody has heard for more than 30 days.
fn unheard_garden() -> String {
    HostKept::of(3, "garden").entry() + "heard = 1\n"
}

#[test]
fn a_list_that_leaves_a_network_no_host_keeps_what_a_session_hands_over_out_of_every_file() {
    let refused = "without the hosts that were taken out here, network local has none left, so nothing was written. Add another with `estafette-keeper network add-host local '<host address line>'` or, where local.toml is gone, join by an invitation that names another; then start this session again. To reach one that was taken out again, move <home>/.config/estafette/networks/local.removed-hosts to another place\n";
    let (home, network) = home_without_the_cellar();
    let of_the_removed_alone = network.text(&[HostKept::of(1, "cellar")]);
    let beside_one_unheard = network.text(&[HostKept::of(1, "cellar")]) + &unheard_garden();
    for (standing, handed) in [
        (Some(&of_the_removed_alone), &of_the_removed_alone),
        (None, &of_the_removed_alone),
        (Some(&beside_one_unheard), &beside_one_unheard),
        (None, &beside_one_unheard),
    ] {
        let file = home.network_file("local");
        match standing {
            Some(text) => fs::write(file, text).unwrap(),
            None => fs::remove_file(file).unwrap(),
        }
        let stood = Stood::in_home(&home);

        let ended = keeping(&home, handed);

        let handed = [(home.root.join("handed"), handed.clone())];
        assert_eq!(home.without_its_path(&told(&ended)), refused);
        assert_eq!(ended.status.code(), Some(REFUSED));
        fs::set_permissions(
            home.root.join("handed"),
            fs::Permissions::from_mode(PRIVATE_FILE_MODE),
        )
        .unwrap();
        stood.assert_grown_by(&home, NewDirectories::NoDirectory, &handed, "refused");
    }
}

#[test]
fn a_command_beside_a_program_that_holds_the_networks_file_leaves_the_list_as_it_stood_too() {
    let (home, _network) = home_without_the_cellar();
    home.add_host(4, "shed");
    let held = fs::File::open(home.network_file("local")).unwrap();
    held.lock().unwrap();

    for words in [
        &["remove-host", "local", "shed.example"][..],
        &["add-host", "local", &host_line(1, "cellar")],
    ] {
        assert_refused(
            &home,
            words,
            NOT_DONE,
            "<home>/.config/estafette/networks/local.toml: another program holds the file",
            NewDirectories::NoDirectory,
        );
    }
}

#[test]
fn an_older_word_of_a_host_at_the_domain_it_was_taken_out_at_does_not_displace_it_from_its_new_one()
{
    let (home, network) = home_without_the_cellar();
    home.add_host(1, "shed");
    let heard_before = HostKept {
        heard: Some(HEARD_BEFORE),
        ..HostKept::of(1, "cellar")
    };

    assert_keeps(&home, &network.text(&[heard_before]));

    let hosts = [HostKept::of(1, "shed"), HostKept::of(3, "garden")];
    assert_names(&home, &network, &hosts, "after the older word");
}

#[test]
fn a_host_that_an_older_keeper_wrote_back_stands_in_no_invitation_and_no_setup_line() {
    let (home, network) = home_without_the_cellar();
    let garden = HostKept::of(3, "garden");
    let written_back = network.text(&[HostKept::of(1, "cellar"), garden.clone()]);
    fs::write(home.network_file("local"), written_back).unwrap();

    assert_done(
        &home,
        &["show-invitation", "local"],
        &(network.invitation("local", std::slice::from_ref(&garden)) + "\n"),
        "",
        NewDirectories::NoDirectory,
        &[],
    );
    assert_prepares_a_host(
        &home,
        "local",
        (&network, &[garden]),
        &home.owner_key("local"),
        &prepared_a_host_of("local"),
    );
}

#[test]
fn a_new_host_can_be_prepared_at_the_domain_of_one_that_was_taken_out_and_written_back() {
    let home = Standing::LocalWithAPreparedHost.home();
    home.add_host(3, "garden");
    let file = home.network_file("local");
    let written_back = fs::read_to_string(&file).unwrap();
    line_printed(&home.typed(&["remove-host", "local", DOMAIN]));
    fs::write(file, written_back).unwrap();

    assert_prepares_a_host(
        &home,
        "local",
        (
            &Network::in_file(&home, "local"),
            &[HostKept::of(3, "garden")],
        ),
        &home.owner_key("local"),
        &prepared_a_host_of("local"),
    );
}

#[test]
fn a_network_joined_again_beside_the_list_is_kept_without_the_host_that_was_taken_out() {
    let (home, network) = home_without_the_cellar();
    fs::remove_file(home.network_file("local")).unwrap();
    let [cellar, garden] = [(1, "cellar"), (3, "garden")].map(|(seed, at)| HostKept::of(seed, at));
    let of_the_removed_alone = network.invitation("local", std::slice::from_ref(&cellar));

    assert_refused(
        &home,
        &["join", &of_the_removed_alone],
        NOT_DONE,
        "every host that the invitation names was taken out of network local here, so nothing was written. Use an invitation that names another host, or, if one of these is to be reached again, move <home>/.config/estafette/networks/local.removed-hosts to another place and run this again",
        NewDirectories::NoDirectory,
    );
    let left = [(
        home.network_file("local"),
        network.text(std::slice::from_ref(&garden)),
    )];
    assert_done(
        &home,
        &["join", &network.invitation("local", &[cellar, garden])],
        "",
        "",
        NewDirectories::NoDirectory,
        &left,
    );
}

#[test]
fn a_host_that_is_added_again_by_its_line_is_off_the_list_and_stays() {
    let (home, network) = home_without_the_cellar();
    let [cellar, garden] = [(1, "cellar"), (3, "garden")].map(|(seed, at)| HostKept::of(seed, at));
    let both = network.text(&[cellar, garden]);
    let left = [
        (home.network_file("local"), both.clone()),
        (list_of(&home, "local"), String::new()),
    ];

    assert_done(
        &home,
        &["add-host", "local", &host_line(1, "cellar")],
        "",
        "",
        NewDirectories::NoDirectory,
        &left,
    );
    assert_keeps(&home, &both);

    let text = fs::read_to_string(home.network_file("local")).unwrap();
    assert_says(&text, &both, "after a session handed it over");
}

#[test]
fn a_host_that_is_not_named_or_is_the_only_one_is_refused_and_every_file_stays() {
    let id = |seed| HostKept::of(seed, "any").id;
    let only = "without that host network local has none left that was added by hand or heard in the last 30 days, and its sessions would meet on this machine alone, so it was not taken out. Add another first: with `estafette-keeper network add-host local '<host address line>'`, the line that a running host printed at its start, or with `estafette-keeper network prepare-host local '<domain>'`, which makes a new one";
    let (two_hosts, _network) = home_with_two_hosts();
    let beside_one_unheard = Standing::LocalWithAHost.home();
    let file = beside_one_unheard.network_file("local");
    let text = fs::read_to_string(&file).unwrap() + &unheard_garden();
    fs::write(file, text).unwrap();
    for (home, named, line) in [
        (&beside_one_unheard, "cellar.example", only),
        (
            &two_hosts,
            "attic.example",
            "network local names no host at attic.example. The domains of its hosts: cellar.example, garden.example",
        ),
        (
            &two_hosts,
            &id(4),
            "network local names no host of that id. The domains of its hosts: cellar.example, garden.example",
        ),
        (
            &Standing::Local.home(),
            "cellar.example",
            "network local names no host here, so there is none to take out",
        ),
        (&Standing::LocalWithAHost.home(), "cellar.example", only),
        (&Standing::LocalWithAHost.home(), &id(1), only),
        (
            &Standing::Nothing.home(),
            "cellar.example",
            &no_network_here("local"),
        ),
    ] {
        assert_refused(
            home,
            &["remove-host", "local", named],
            NOT_DONE,
            line,
            NewDirectories::NoDirectory,
        );
    }
}

#[test]
fn a_host_is_the_only_one_where_every_other_was_taken_out_and_an_older_keeper_wrote_it_back() {
    let (home, network) = home_without_the_cellar();
    let written_back =
        network.text(&[(1, "cellar"), (3, "garden")].map(|(seed, at)| HostKept::of(seed, at)));
    fs::write(home.network_file("local"), written_back).unwrap();
    let stood = Stood::in_home(&home);

    let refused = home.typed(&["remove-host", "local", "garden.example"]);

    assert_eq!(refused.status.code(), Some(NOT_DONE));
    assert!(told(&refused).starts_with("without that host network local has none left "));
    stood.assert_grown_by(&home, NewDirectories::NoDirectory, &[], "the only one");
}

/// The refusal to take out one of the two hosts in the cellar, with what is told of which answers.
fn two_in_the_cellar(answering: &str) -> String {
    let mut ids = [1, 5].map(|seed| HostKept::of(seed, "cellar").id);
    ids.sort();
    format!(
        "network local names 2 hosts at cellar.example, so none was taken out: {}. {answering}. Take out the one that is gone by its id: `estafette-keeper network remove-host local '<id>'`",
        ids.join(", ")
    )
}

#[test]
fn of_two_hosts_at_one_domain_none_is_taken_out_by_the_domain_and_one_alone_by_its_id() {
    let home = Standing::LocalWithAHost.home();
    home.add_host(5, "cellar");
    let network = Network::in_file(&home, "local");
    let [first, second] = [1, 5].map(|seed| HostKept::of(seed, "cellar"));

    assert_refused(
        &home,
        &["remove-host", "local", "cellar.example"],
        NOT_DONE,
        &two_in_the_cellar("None of them answers there now"),
        NewDirectories::NoDirectory,
    );
    let left = [
        (
            home.network_file("local"),
            network.text(std::slice::from_ref(&second)),
        ),
        (list_of(&home, "local"), line_of(&first)),
    ];
    assert_done(
        &home,
        &["remove-host", "local", &first.id],
        "",
        STILL_NAMED,
        NewDirectories::NoDirectory,
        &left,
    );
}

#[test]
fn of_two_hosts_at_one_domain_it_is_told_why_nobody_asked_which_answers() {
    let home = Standing::LocalWithAHost.home();
    home.add_host(5, "cellar");
    let home = home.with_variable("HTTPS_PROXY", "http://");

    assert_refused(
        &home,
        &["remove-host", "local", "cellar.example"],
        NOT_DONE,
        &two_in_the_cellar(
            "Which of them answers there now is not known: the environment variable HTTPS_PROXY names a web proxy by an address that cannot be read, not shown here since it may hold a password; such an address reads http://proxy.example.com:3128",
        ),
        NewDirectories::NoDirectory,
    );
}

/// What makes a list one that nobody can read.
type SpoilingTheList = fn(&Path);

#[test]
fn a_list_that_cannot_be_read_is_told_by_its_path_and_nothing_is_written() {
    const LIST: &str = "<home>/.config/estafette/networks/local.removed-hosts";
    let no_host = format!(
        "{LIST}: line 2 names no host that was taken out: a line holds a host's id, a space and its domain. Mend that line, or move the file to another place, after which each host in it can come back by its own word"
    );
    let closed = format!("{LIST}: Permission denied (os error 13)");
    let gone = format!(
        "{LIST} is a link to a file that is not there: put that file back, or move the link to another place"
    );
    let spoilings: [(SpoilingTheList, &str); 3] = [
        (
            |list| {
                let text = fs::read_to_string(list).unwrap();
                fs::write(list, text + "the one in the shed\n").unwrap();
            },
            &no_host,
        ),
        (
            |list| fs::set_permissions(list, fs::Permissions::from_mode(CLOSED_TO_ALL)).unwrap(),
            &closed,
        ),
        (
            |list| {
                fs::remove_file(list).unwrap();
                symlink("nowhere", list).unwrap();
            },
            &gone,
        ),
    ];
    for (spoil, line) in spoilings {
        let (home, network) = home_without_the_cellar();
        let invitation = network.invitation("local", &[HostKept::of(3, "garden")]);
        spoil(&list_of(&home, "local"));

        for words in [
            &["remove-host", "local", "garden.example"][..],
            &["add-host", "local", &host_line(1, "cellar")],
            &["show-invitation", "local"],
            &["prepare-host", "local", DOMAIN],
        ] {
            assert_refused_beside_the_list(&home, words, line);
        }
        let kept = fs::read_to_string(home.network_file("local")).unwrap();
        let handed = network.text(&[HostKept::of(4, "shed")]);
        for the_file_is_gone in [false, true] {
            if the_file_is_gone {
                fs::remove_file(home.network_file("local")).unwrap();
            }
            let refused = keeping(&home, &handed);
            assert_eq!(
                home.without_its_path(&refusal(&refused)),
                format!("{line}\n")
            );
        }
        assert!(!home.network_file("local").exists());
        assert_refused_beside_the_list(&home, &["join", &invitation], line);
        fs::write(home.network_file("local"), kept).unwrap();
        assert_says(
            network_line_with(&home, "").as_str(),
            &network_line_of("local"),
            "what the verb prints",
        );
    }
}

/// Requires that the words are refused with the line beside a list that this test may not read either, and leave the network's file as it stood.
#[track_caller]
fn assert_refused_beside_the_list(home: &Home, words: &[&str], line: &str) {
    let file = home.network_file("local");
    let stood = fs::read_to_string(&file).ok();
    let paths = home.paths_with_modes();
    let case = in_form(&format!("{words:?}"));

    let refused = home.typed(words);

    assert_says(
        &home.without_its_path(&told(&refused)),
        &format!("{line}\n"),
        &case,
    );
    assert_eq!(refused.status.code(), Some(NOT_DONE), "{case}");
    assert_eq!(home.paths_with_modes(), paths, "{case}");
    let stands = fs::read_to_string(&file).ok();
    assert!(stands == stood, "{case}: the network's file was changed");
}
