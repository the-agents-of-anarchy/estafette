//! A host that has its network from its keeper, points 9 and 11 of spec/the-program-keeps-no-identity-file.md: its own files under the name that was told, what it learns handed over, and no run of its keeper left behind.

use std::io::Write;
use std::net::Ipv4Addr;

use estafette::cli::infra::RUN_INFRASTRUCTURE_COMMAND;
use estafette::invite::parse_host_line;
use iroh::{EndpointAddr, PublicKey, TransportAddr};

use super::commands_beside_a_session::{
    assert_says_nothing_of_the_keeper, failures_in_the_debug_file, home_beside_a_kept_host,
    told_of_the_host_that_stays, told_of_the_network_as,
};
use super::keeping_the_hosts::{
    AS_THE_REAL_KEEPER, FIRST_RELAY, Host, KEEP_NETWORK, SECOND_RELAY, TAKEN_HOST,
    wall_clock_seconds,
};
use super::refused_or_failed::{
    GIVEN_UP, NO_ANSWER_IN_TIME, SENTENCE, never_answering, told_of_a_failing,
};
use super::staying_in_its_network::HOSTS_NOT_SAVED;
use super::*;
use crate::port_for_one_test::port_for_one_test;

/// The domain of the host, which leads nowhere.
pub const DOMAIN: &str = "relay.estafette.invalid";
/// The address that the host serves on, on this machine alone.
pub const BIND_ADDRESS: &str = "127.0.0.1";
/// The one network at the keeper, of another name than the one that it makes by itself.
const OFFICE: &str = "office";
/// The directory of a host's own files, from the home.
const FILES_OF_A_HOST_FROM_HOME: &str = ".local/share/estafette/infra";
const USAGE_ERROR_CODE: i32 = 2;
const FAILURE_CODE: i32 = 1;
/// The permission bits of a directory that takes no entry.
const TAKES_NO_ENTRY_MODE: u32 = 0o500;
/// The directory of the traces, from the home.
const TRACES_FROM_HOME: &str = ".local/share/estafette/traces";
/// The option by which a command writes a trace.
const DEBUG: &str = "--debug";
/// What the trace's line of a connection holds that the process has closed itself.
const CLOSED_BY_THE_HOST: [&str; 2] = ["transport.connection_closed", "this_side"];
/// What the trace's line of hosts that were not kept holds.
const NOT_KEPT: [&str; 2] = ["gossip.known_hosts_not_saved", ""];
/// Each signal that ends a host.
const SIGNALS_THAT_END_A_HOST: [Signal; 2] = [Signal::SIGINT, Signal::SIGTERM];

impl Home {
    /// The command of a host beside the stand-in keeper, its relay behind a proxy on a port of its own, with the option that says whether it writes a trace.
    fn host_command(&self, trace_option: &str) -> Command {
        let port = port_for_one_test().to_string();
        self.command(
            Path::new(ESTAFETTE),
            &[
                RUN_INFRASTRUCTURE_COMMAND,
                KEEPER_OPTION,
                STAND_IN,
                trace_option,
                BIND_ADDRESS,
                DOMAIN,
                "--behind-proxy",
                &port,
            ],
        )
    }

    /// The end of a host without a trace that is refused before it serves.
    fn refused_host(&self) -> Output {
        self.refused_host_with(NO_DEBUG)
    }

    /// The end of a host that is refused before it serves, with the option that says whether it writes a trace.
    fn refused_host_with(&self, trace_option: &str) -> Output {
        self.host_command(trace_option)
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap()
    }

    /// The directory of the host's own files in this home.
    fn files_of_the_host(&self) -> PathBuf {
        self.root.join(FILES_OF_A_HOST_FROM_HOME)
    }

    /// A home of a certified host whose keeper keeps the one network of the name, with the host's id.
    fn of_a_certified_host(tag: &str, network: &str) -> (Self, PublicKey) {
        let home = Self::empty(tag).with_closed(NETWORKS_FROM_HOME);
        home.type_to_the_keeper(&["network", "create", network]);
        let address_line = String::from_utf8(home.refused_host().stdout).unwrap();
        let certified =
            home.typed_to_the_keeper(&["network", "certify", network, address_line.trim_end()]);
        fs::write(
            home.files_of_the_host().join(format!("{network}.cert")),
            certified.stdout,
        )
        .unwrap();
        let host = parse_host_line(address_line.trim_end()).unwrap().id;
        (home, PublicKey::from_bytes(host.as_bytes()).unwrap())
    }

    /// A host with the option that says whether it writes a trace, its standard error kept in a file.
    fn started_host(&self, trace_option: &str) -> Session {
        Session::start(
            &mut self.host_command(trace_option),
            self.root.join("host.stderr"),
        )
    }

    /// A running host that has yet to hand its keeper the newer word of a host it learned, with the host that told it so.
    fn host_with_a_newer_word_to_keep(tag: &str) -> (Self, Session, Host) {
        let (home, id) = Self::of_a_certified_host(tag, OFFICE);
        let running = home.started_host(DEBUG);
        let another = home.host_beside_the_host(&running, OFFICE, id);
        let (learned, now) = (SecretKey::generate(), wall_clock_seconds());
        another.tells_of(&learned, FIRST_RELAY, now);
        found_in_time("first word of the host at the keeper", || {
            home.kept_network_named(OFFICE).hosts.pop()
        });
        another.tells_of(&learned, SECOND_RELAY, now.saturating_add(1));
        home.wait_until_traced_times(2, "both words of the host", TAKEN_HOST);
        (home, running, another)
    }

    /// The place of the first line of this home's trace that holds every one of the parts.
    fn place_in_the_trace(&self, parts: [&str; 2]) -> Option<usize> {
        self.trace_texts().iter().find_map(|trace| {
            trace
                .lines()
                .position(|line| parts.iter().all(|part| line.contains(part)))
        })
    }

    /// Another host of the network of the name beside the running one of the id.
    fn host_beside_the_host(&self, running: &Session, network: &str, id: PublicKey) -> Host {
        self.host_beside_the_one_at(network, address_of_the_host(running.child.id(), id))
    }
}

/// The sockets that the process holds of the selected ones, as `lsof` names them.
fn sockets_of(process_id: u32, selection: &[&str]) -> String {
    let listing = Command::new("lsof")
        .args(["-nP", "-a", "-p", &process_id.to_string(), "-Fn"])
        .args(selection)
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();
    String::from_utf8(listing.stdout).unwrap()
}

/// The address of the host of the id at the ports that its process holds.
fn address_of_the_host(process_id: u32, id: PublicKey) -> EndpointAddr {
    let ports = found_in_time("port of the host's endpoint", || {
        let held: Vec<u16> = sockets_of(process_id, &["-i4UDP"])
            .lines()
            .filter_map(|line| line.strip_prefix("n*:")?.parse().ok())
            .collect();
        (!held.is_empty()).then_some(held)
    });
    EndpointAddr::from_parts(
        id,
        ports
            .into_iter()
            .map(|port| TransportAddr::Ip((Ipv4Addr::LOCALHOST, port).into())),
    )
}

/// Ends the host by the signal, requires it to end well and in the time that it takes without a keeper, and none of its keeper's children to run on.
#[track_caller]
fn assert_ends_well_with_its_keeper(home: &Home, host: &mut Session, signal: Signal) {
    let signaled = Instant::now();
    send_signal(host.child.id(), signal);
    let exit = host.exit_in_time();
    let took = signaled.elapsed();

    home.assert_every_child_ends();
    assert!(
        exit.is_some_and(|exit| exit.success()),
        "{signal}: {exit:?}; {}",
        host.standard_error()
    );
    assert!(took < ENDS_WITHIN, "{signal}: {took:?}");
}

#[test]
fn serves_the_network_that_was_told_by_its_own_files_of_that_name_and_hands_a_host_it_learns_to_its_file()
 {
    let (home, id) = Home::of_a_certified_host("host-serves", OFFICE);
    let mut host = home.started_host(NO_DEBUG);
    let another = home.host_beside_the_host(&host, OFFICE, id);
    home.type_to_the_keeper(&["network", "create", LOCAL_NETWORK]);

    another.tells_of_a_host_at(FIRST_RELAY);
    let kept = found_in_time("host in the file of the network", || {
        home.kept_network_named(OFFICE).hosts.pop()
    });
    drop(another);
    send_signal(host.child.id(), Signal::SIGTERM);
    let exit = host.exit_in_time();

    assert!(exit.is_some_and(|exit| exit.success()), "{exit:?}");
    assert_eq!(kept.relay, FIRST_RELAY);
    assert_eq!(home.kept_network().hosts, []);
    assert_eq!(home.asked(), ["network", "network", "keep-network"]);
    assert_eq!(told_beside_the_usual_line(&host.standard_error()), "");
    let mut files: Vec<_> = fs::read_dir(home.files_of_the_host())
        .unwrap()
        .map(|file| file.unwrap().file_name().into_string().unwrap())
        .collect();
    files.sort_unstable();
    assert_eq!(files, ["office.cert", "office.key", "office.ts"]);
}

#[test]
fn is_refused_before_it_makes_a_file_where_its_keeper_tells_no_name() {
    let (network, _owner) = network_without_a_host();
    let home = Home::empty("host-nameless").with_network(&network);

    let refused = home.refused_host();

    assert_eq!(refused.status.code(), Some(FAILURE_CODE));
    assert!(refused.stdout.is_empty(), "{:?}", refused.stdout);
    assert_eq!(
        String::from_utf8(refused.stderr).unwrap(),
        "the keeper told a network without its name, by which this host finds its own key, certificate and record counter, so the host was not started\n"
    );
    assert!(!home.files_of_the_host().exists());
}

/// Requires the host to have gone on to its missing certificate, and gives what it said before.
#[track_caller]
fn told_before_the_missing_certificate(host: Output) -> String {
    assert_eq!(host.status.code(), Some(FAILURE_CODE));
    let told = String::from_utf8(host.stderr).unwrap();
    let last = told.lines().last().unwrap_or_default();
    assert!(last.contains("holds no certificate"), "{told}");
    told.strip_suffix(&format!("{last}\n")).unwrap().to_owned()
}

#[test]
fn goes_on_without_a_runtime_directory_where_none_can_be_made() {
    let home = Home::empty("host-no-runtime");
    home.type_to_the_keeper(&["network", "create", OFFICE]);
    let takes_no_entry = home.root.join("takes-no-entry");
    fs::create_dir(&takes_no_entry).unwrap();
    fs::set_permissions(&takes_no_entry, Permissions::from_mode(TAKES_NO_ENTRY_MODE)).unwrap();
    let home = home.with_variable("XDG_RUNTIME_DIR", takes_no_entry.to_str().unwrap());

    let before = told_before_the_missing_certificate(home.refused_host());

    assert_eq!(before, "");
    assert_eq!(fs::read_dir(takes_no_entry).unwrap().count(), 0);
}

#[test]
fn goes_on_without_debug_files_where_none_can_be_written() {
    let home = Home::empty("host-no-trace").with_closed(TRACES_FROM_HOME);

    let before = told_before_the_missing_certificate(home.refused_host_with(DEBUG));

    assert!(
        before.starts_with("no debug trace is written: ") && before.lines().count() == 1,
        "{before}"
    );
}

#[test]
fn is_refused_the_name_of_a_network_beside_its_keeper_wherever_among_its_words_it_stands() {
    let home = Home::empty("host-named");
    for words in [
        [OFFICE, BIND_ADDRESS, DOMAIN],
        [BIND_ADDRESS, DOMAIN, OFFICE],
    ] {
        let named = [
            &[RUN_INFRASTRUCTURE_COMMAND, KEEPER_OPTION, STAND_IN][..],
            &words,
        ]
        .concat();
        let refused = home.estafette(&named);

        assert_eq!(refused.status.code(), Some(USAGE_ERROR_CODE));
        assert_eq!(
            String::from_utf8(refused.stderr).unwrap(),
            format!("{NAME_BESIDE_THE_KEEPER}\n")
        );
    }
    assert_eq!(home.asked(), Vec::<String>::new());
}

#[test]
fn passes_a_refusal_of_its_keeper_on_word_for_word() {
    let home = Home::empty("host-refused")
        .with_keeper_doing("network", &format!("echo '{SENTENCE}' >&2\nexit 3"));

    let refused = home.refused_host();

    assert_eq!(refused.status.code(), Some(FAILURE_CODE));
    assert_eq!(
        String::from_utf8(refused.stderr).unwrap(),
        format!("{SENTENCE}\n")
    );
    assert!(!home.files_of_the_host().exists());
}

#[test]
fn bears_the_name_of_the_invitation_it_is_handed_whether_or_not_its_keeper_has_that_network_or_tells_its_name()
 {
    let (network, _owner) = network_without_a_host();
    let invited = |tag| {
        Home::empty(tag).with_variable(INVITATION_VARIABLE, &line_of_an_invitation_to(&network))
    };
    for home in [
        invited("host-invited"),
        invited("host-named-too").with_variable(NETWORK_VARIABLE, INVITED_NETWORK),
        invited("host-kept-nameless").with_network(&network),
        invited("host-kept-and-named")
            .with_variable(NETWORK_VARIABLE, INVITED_NETWORK)
            .with_network(&network),
    ] {
        let uncertified = home.refused_host();

        assert_eq!(uncertified.status.code(), Some(FAILURE_CODE));
        let told = String::from_utf8(uncertified.stderr).unwrap();
        let certificate = home
            .files_of_the_host()
            .join(format!("{INVITED_NETWORK}.cert"));
        assert!(
            told.starts_with(&format!("{} holds no certificate", certificate.display())),
            "{told}"
        );
        assert_eq!(home.asked(), ["network"]);
    }
}

#[test]
fn hands_a_host_it_learns_to_its_keeper_beside_an_invitation_to_the_network_it_keeps() {
    let (home, id) = Home::of_a_certified_host("host-invited-serves", INVITED_NETWORK);
    let line = line_of_an_invitation_to(&home.kept_network_named(INVITED_NETWORK));
    let home = home.with_variable(INVITATION_VARIABLE, &line);
    let mut host = home.started_host(NO_DEBUG);
    let another = home.host_beside_the_host(&host, INVITED_NETWORK, id);

    another.tells_of_a_host_at(FIRST_RELAY);
    found_in_time("host in the file of the network", || {
        home.kept_network_named(INVITED_NETWORK)
            .hosts
            .into_iter()
            .find(|kept| kept.relay == FIRST_RELAY)
    });
    drop(another);
    send_signal(host.child.id(), Signal::SIGTERM);

    let exit = host.exit_in_time();
    assert!(exit.is_some_and(|exit| exit.success()), "{exit:?}");
}

#[test]
fn tells_in_its_debug_file_of_a_keeper_that_does_not_have_the_network_of_its_invitation() {
    let (network, _owner) = network_without_a_host();
    let home = Home::empty("host-refusal-traced")
        .with_variable(INVITATION_VARIABLE, &line_of_an_invitation_to(&network));

    let before = told_before_the_missing_certificate(home.refused_host_with(DEBUG));

    assert_says_nothing_of_the_keeper(&before);
    assert_eq!(
        failures_in_the_debug_file(&home),
        told_of_the_network_as("refused")
    );
}

#[test]
fn tells_of_another_host_that_its_keeper_and_its_invitation_name_at_two_domains() {
    let home = home_beside_a_kept_host("host-beside-moved", |kept| kept);

    let before = told_before_the_missing_certificate(home.refused_host());

    assert_eq!(before, told_of_the_host_that_stays() + "\n");
}

#[test]
fn refuses_an_invitation_that_cannot_be_read_as_every_command_beside_a_keeper_does() {
    let home =
        Home::empty("host-uninvited").with_variable(INVITATION_VARIABLE, "come in, all of you");

    let refused = home.refused_host();
    let peers_refused = home.estafette(&["show-peers", NO_DEBUG, KEEPER_OPTION, STAND_IN]);

    assert_eq!(refused.status.code(), Some(USAGE_ERROR_CODE));
    assert_eq!(peers_refused.status.code(), Some(USAGE_ERROR_CODE));
    assert_eq!(refused.stderr, peers_refused.stderr);
    assert_eq!(home.asked(), Vec::<String>::new());
}

#[test]
fn ends_well_and_leaves_no_keeper_behind_that_has_not_told_the_network() {
    for signal in SIGNALS_THAT_END_A_HOST {
        let home = Home::empty("host-silent").with_keeper_doing("network", &never_answering());
        let mut host = home.started_host(NO_DEBUG);
        home.wait_until_the_keeper_is_silent();

        assert_ends_well_with_its_keeper(&home, &mut host, signal);

        assert_eq!(told_beside_the_usual_line(&host.standard_error()), "");
        assert!(!home.files_of_the_host().exists());
    }
}

#[test]
fn ends_well_and_leaves_no_keeper_behind_that_has_not_kept_a_host_it_learned() {
    let (home, id) = Home::of_a_certified_host("host-unkept", OFFICE);
    home.have_the_keeper_do(KEEP_NETWORK, &never_answering());
    let mut host = home.started_host(NO_DEBUG);
    let another = home.host_beside_the_host(&host, OFFICE, id);
    another.tells_of_a_host_at(FIRST_RELAY);
    home.wait_until_the_keeper_is_silent();
    drop(another);

    assert_ends_well_with_its_keeper(&home, &mut host, Signal::SIGTERM);

    assert_eq!(
        lines_told_with(&host, HOSTS_NOT_SAVED),
        format!(
            "{HOSTS_NOT_SAVED}{}\n",
            told_of_a_failing(KEEP_NETWORK, GIVEN_UP)
        )
    );
}

#[test]
fn leaves_the_network_beside_the_last_word_to_its_silent_keeper_and_not_after_it() {
    let (home, mut host, another) = Home::host_with_a_newer_word_to_keep("host-silent-end");
    home.have_the_keeper_do(KEEP_NETWORK, &never_answering());

    send_signal(host.child.id(), Signal::SIGTERM);
    let exit = host.exit_in_time();
    drop(another);

    home.assert_every_child_ends();
    assert!(exit.is_some_and(|exit| exit.success()), "{exit:?}");
    let [left, given_up] =
        [CLOSED_BY_THE_HOST, NOT_KEPT].map(|parts| home.place_in_the_trace(parts).expect(parts[0]));
    assert!(
        left < given_up,
        "left at line {left}, given up at {given_up}"
    );
    assert_eq!(
        lines_told_with(&host, HOSTS_NOT_SAVED),
        format!(
            "{HOSTS_NOT_SAVED}{}\n",
            told_of_a_failing(KEEP_NETWORK, NO_ANSWER_IN_TIME)
        )
    );
}

#[test]
fn has_its_last_word_kept_by_a_keeper_that_answers_once_its_relay_is_gone() {
    let (home, mut host, another) = Home::host_with_a_newer_word_to_keep("host-late-word");
    let mut told = home.pipe_to_the_keeper("told");
    home.have_the_keeper_do(
        KEEP_NETWORK,
        &format!("read told < \"$STAND_IN/told\"\n{AS_THE_REAL_KEEPER}"),
    );

    send_signal(host.child.id(), Signal::SIGTERM);
    home.wait_until_asked_to_keep_the_network(2);
    found_in_time("end of the host's relay", || {
        sockets_of(host.child.id(), &["-iTCP", "-sTCP:LISTEN"])
            .is_empty()
            .then_some(())
    });
    told.write_all(b"go on\n").unwrap();
    let exit = host.exit_in_time();
    drop(another);

    assert!(exit.is_some_and(|exit| exit.success()), "{exit:?}");
    assert_eq!(lines_told_with(&host, HOSTS_NOT_SAVED), "");
    let kept = home.kept_network_named(OFFICE).hosts.pop().unwrap();
    assert_eq!(kept.relay, SECOND_RELAY);
}
