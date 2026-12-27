#[cfg(test)]
#[path = "common/bounded_command.rs"]
mod bounded_command;
#[cfg(test)]
#[path = "common/bounded_lines.rs"]
mod bounded_lines;
#[cfg(test)]
#[path = "common/fresh_directory.rs"]
mod fresh_directory;
#[cfg(test)]
#[path = "common/port_for_one_test.rs"]
mod port_for_one_test;
#[cfg(test)]
#[path = "common/remove_scratch.rs"]
mod remove_scratch;
#[cfg(test)]
#[path = "common/this_process_directory.rs"]
mod this_process_directory;

/// The rule by which a test is given a port, held to in processes of their own and in every source.
#[cfg(test)]
mod a_port_for_one_test {
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::io::{self, Write};
    use std::net::{Ipv4Addr, Ipv6Addr, TcpListener, UdpSocket};
    use std::num::NonZeroU16;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, ExitStatus, Stdio};
    use std::sync::{Mutex, MutexGuard, PoisonError};

    use super::bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound, wait_with_output_within};
    use super::bounded_lines::first_lines_within;
    use super::port_for_one_test::{port_for_one_test, ports_claimed_in};
    use super::remove_scratch::remove_scratch;
    use super::this_process_directory::fresh_directory_of_this_process_in;

    /// The variable that makes a test of this file do the part of a child process, started by the test itself.
    const RUNS_AS_A_CHILD: &str = "ESTAFETTE_TEST_RUNS_AS_A_CHILD_THAT_TAKES_PORTS";
    /// How many processes take ports at once.
    const PROCESSES_AT_ONCE: usize = 16;
    /// How many ports each of them takes, more than lie between the first ports of processes whose ids follow each other in any arithmetic on the id.
    const PORTS_EACH_TAKES: usize = 128;
    /// The lowest port a test may be given, above the ports of common services.
    const LOWEST_PORT_A_TEST_IS_GIVEN: NonZeroU16 = NonZeroU16::new(10_000).unwrap();
    /// The lowest port of a card, below which every port a test is given lies.
    const LOWEST_PORT_OF_A_CARD: NonZeroU16 = NonZeroU16::new(20_000).unwrap();
    /// The variable that names the directory a child keeps its claim in.
    const CLAIM_DIRECTORY: &str = "ESTAFETTE_TEST_CLAIM_DIRECTORY";
    /// The variable that names the port a child claims.
    const CLAIMED_PORT: &str = "ESTAFETTE_TEST_CLAIMED_PORT";
    /// What a child says once its port is claimed.
    const CLAIMED: &str = "claimed\n";
    /// The mode of a directory its owner alone may use.
    const OWNER_ALONE: u32 = 0o700;
    /// The mode of a directory every user may write to.
    const OPEN_TO_ALL: u32 = 0o777;
    /// The bits of a mode that say who may do what.
    const PERMISSION_BITS: u32 = 0o7777;

    /// The directories, from this package's, beneath which every Rust source is searched.
    const SEARCHED_DIRECTORIES: [&str; 2] = [".", "../bridges/claude"];
    /// The one source that may bind a socket to see whether it can be: the home of the rule, which then holds the port by a claim.
    const HOME_OF_THE_RULE: &str = "tests/common/port_for_one_test.rs";
    /// What binds a socket that has a port.
    const BINDS_A_PORT: [&str; 2] = ["UdpSocket::bind(", "TcpListener::bind("];
    /// What reads a socket's port in the statement that binds it, after which the socket is gone.
    const READS_THE_ADDRESS: &str = ".local_addr(";
    /// What asks only whether a socket could be bound.
    const ASKS_WHETHER_IT_BOUND: [&str; 2] = [".is_ok()", ".is_err()"];
    /// The end of a bind that asks for any port, so that asking whether it bound learns none.
    const OF_ANY_PORT: &str = ",0))";
    /// What a number made up from the process's id is made of.
    const PROCESS_ID: &str = "process::id()";
    /// What a constant that holds ports is named with.
    const NAMES_PORTS: &str = "PORT";

    /// Whether the statement, written without blanks, takes a port and lets it go, or makes one up.
    fn lets_a_port_go(statement: &str) -> bool {
        let binds = BINDS_A_PORT.iter().any(|bind| statement.contains(bind));
        let asks = ASKS_WHETHER_IT_BOUND
            .iter()
            .any(|ask| statement.contains(ask));
        binds && (statement.contains(READS_THE_ADDRESS) || asks && !statement.contains(OF_ANY_PORT))
            || statement.contains(PROCESS_ID) && statement.contains(NAMES_PORTS)
    }

    /// The statements of the source that let a port go or make one up, each written without blanks.
    fn statements_letting_a_port_go(source: &str) -> Vec<String> {
        source
            .split_whitespace()
            .collect::<String>()
            .split([';', '{', '}'])
            .filter(|statement| lets_a_port_go(statement))
            .map(str::to_owned)
            .collect()
    }

    /// Every Rust source beneath the directory.
    fn rust_sources_beneath(directory: &Path) -> Vec<PathBuf> {
        fs::read_dir(directory)
            .unwrap()
            .flat_map(|entry| {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    rust_sources_beneath(&path)
                } else if path.extension().is_some_and(|extension| extension == "rs") {
                    vec![path]
                } else {
                    Vec::new()
                }
            })
            .collect()
    }

    #[test]
    fn no_source_takes_a_port_and_lets_it_go_but_the_home_of_the_rule() {
        let package = Path::new(env!("CARGO_MANIFEST_DIR"));

        let found: BTreeMap<String, Vec<String>> = SEARCHED_DIRECTORIES
            .iter()
            .flat_map(|searched| {
                rust_sources_beneath(&package.join(searched))
                    .into_iter()
                    .map(|source| {
                        let statements =
                            statements_letting_a_port_go(&fs::read_to_string(&source).unwrap());
                        let named = source.strip_prefix(package).unwrap().display();
                        (named.to_string(), statements)
                    })
            })
            .filter(|(_source, statements)| !statements.is_empty())
            .collect();

        assert_eq!(
            found.keys().collect::<Vec<_>>(),
            [HOME_OF_THE_RULE],
            "take a port by port_for_one_test, or hold the socket you bound: {found:#?}"
        );
    }

    #[test]
    fn the_search_refuses_each_way_of_letting_a_port_go_and_no_socket_that_is_held() {
        let refused = [
            concat!(
                "let port = UdpSocket::",
                "bind((host, 0))?.local_addr()?.port();"
            ),
            concat!(
                "ports.find(|port| TcpListener::",
                "bind((host, *port)).is_ok());"
            ),
            concat!("assert!(!UdpSocket::", "bind(socket).is_err());"),
            concat!("let first = LOWEST_PORT + std::process::", "id() % SPREAD;"),
        ];
        let held = [
            concat!("let listener = TcpListener::", "bind((host, 0))?;"),
            concat!(
                "let ipv6 = UdpSocket::",
                "bind((Ipv6Addr::UNSPECIFIED, 0)).is_ok();"
            ),
            concat!(
                "let scratch = format!(\"report-{}\", std::process::",
                "id());"
            ),
        ];

        for source in refused {
            assert_eq!(statements_letting_a_port_go(source).len(), 1, "{source}");
        }
        for source in held {
            assert_eq!(statements_letting_a_port_go(source), Vec::<String>::new());
        }
    }

    /// Held by each test of this file, since a child one of them spawns holds a copy of every socket and lock of the others until it execs.
    static ONE_TEST_AT_A_TIME: Mutex<()> = Mutex::new(());

    /// Waits until no other test of this file runs, and keeps the others waiting until the guard drops.
    fn apart_from_the_other_tests() -> MutexGuard<'static, ()> {
        ONE_TEST_AT_A_TIME
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// This test run again as the only test of a child process.
    #[track_caller]
    fn this_test_again(environment: &[(&str, &str)]) -> Command {
        let this_test = std::thread::current().name().unwrap().to_owned();
        let mut again = Command::new(std::env::current_exe().unwrap());
        again
            .args(["--exact", &this_test, "--nocapture"])
            .env(RUNS_AS_A_CHILD, "1")
            .envs(environment.iter().copied());
        again
    }

    /// This test run again beside the caller, which holds its standard input and standard error.
    #[track_caller]
    fn this_test_started_beside(environment: &[(&str, &str)]) -> Child {
        this_test_again(environment)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    /// The first lines of the child's standard error, the given count of them.
    #[track_caller]
    fn first_lines_said_by(child: &mut Child, count: usize) -> Vec<String> {
        first_lines_within(child.stderr.take().unwrap(), count, COMMAND_ENDS_WITHIN).unwrap()
    }

    /// Lets the child's standard input close and gives its exit.
    #[track_caller]
    fn exit_once_its_input_closes(mut child: Child) -> ExitStatus {
        drop(child.stdin.take());
        wait_with_output_within(child, COMMAND_ENDS_WITHIN)
            .unwrap()
            .status
    }

    /// A directory for claims that is private to the user and that no other test reads.
    #[track_caller]
    fn claims_of_its_own() -> PathBuf {
        let claims =
            fresh_directory_of_this_process_in(&std::env::temp_dir(), "port-claims").unwrap();
        fs::set_permissions(&claims, fs::Permissions::from_mode(OWNER_ALONE)).unwrap();
        claims
    }

    /// The part of a child that takes its ports once told to, says each, and keeps them until its standard input closes.
    fn take_ports_when_told() {
        let mut told = String::new();
        io::stdin().read_line(&mut told).unwrap();
        for _ in 0..PORTS_EACH_TAKES {
            writeln!(io::stderr(), "{}", port_for_one_test()).unwrap();
        }
        io::stdin().read_line(&mut told).unwrap();
    }

    #[test]
    fn tests_that_take_ports_at_once_in_processes_of_their_own_are_given_no_port_twice_and_each_can_be_bound()
     {
        if std::env::var_os(RUNS_AS_A_CHILD).is_some() {
            take_ports_when_told();
            return;
        }
        let _apart = apart_from_the_other_tests();
        let mut children: Vec<Child> = (0..PROCESSES_AT_ONCE)
            .map(|_| this_test_started_beside(&[]))
            .collect();
        for child in &mut children {
            writeln!(child.stdin.as_mut().unwrap()).unwrap();
        }

        let taken: Vec<NonZeroU16> = children
            .iter_mut()
            .flat_map(|child| first_lines_said_by(child, PORTS_EACH_TAKES))
            .map(|line| line.trim_end().parse().unwrap_or_else(|_| panic!("{line}")))
            .collect();

        assert_eq!(taken.len(), PROCESSES_AT_ONCE * PORTS_EACH_TAKES);
        let distinct: BTreeSet<NonZeroU16> = taken.iter().copied().collect();
        assert_eq!(
            taken.len() - distinct.len(),
            0,
            "ports given to more than one taker"
        );
        assert!(distinct.first() >= Some(&LOWEST_PORT_A_TEST_IS_GIVEN));
        assert!(distinct.last() < Some(&LOWEST_PORT_OF_A_CARD));
        let _bound: Vec<(UdpSocket, TcpListener)> = distinct
            .iter()
            .map(|port| {
                (
                    UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port.get())).unwrap(),
                    TcpListener::bind((Ipv4Addr::LOCALHOST, port.get())).unwrap(),
                )
            })
            .collect();
        for child in children {
            let exit = exit_once_its_input_closes(child);
            assert!(exit.success(), "{exit}");
        }
    }

    /// The part of a child that claims the port its environment names and keeps it until its standard input closes.
    fn claim_the_named_port() {
        let directory = PathBuf::from(std::env::var_os(CLAIM_DIRECTORY).unwrap());
        let port: u16 = std::env::var(CLAIMED_PORT).unwrap().parse().unwrap();
        assert!(ports_claimed_in(&directory, &BTreeSet::from([port])));
        write!(io::stderr(), "{CLAIMED}").unwrap();
        io::stdin().read_line(&mut String::new()).unwrap();
    }

    #[test]
    fn a_port_is_given_to_no_other_process_until_the_one_that_has_it_ends_also_when_that_one_is_killed()
     {
        if std::env::var_os(RUNS_AS_A_CHILD).is_some() {
            claim_the_named_port();
            return;
        }
        let _apart = apart_from_the_other_tests();
        let port = port_for_one_test().get();
        let claims = claims_of_its_own();
        let environment = [
            (CLAIM_DIRECTORY, claims.to_str().unwrap()),
            (CLAIMED_PORT, &port.to_string()),
        ];
        let ended = this_test_again(&environment)
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&ended.stderr), CLAIMED);
        let mut holder = this_test_started_beside(&environment);
        assert_eq!(first_lines_said_by(&mut holder, 1), [CLAIMED]);

        let claimed_beside_the_holder = ports_claimed_in(&claims, &BTreeSet::from([port]));
        holder.kill().unwrap();
        let exit = exit_once_its_input_closes(holder);
        let claimed_after_the_holder = ports_claimed_in(&claims, &BTreeSet::from([port]));

        assert!(!claimed_beside_the_holder);
        assert!(!exit.success(), "{exit}");
        assert!(claimed_after_the_holder);
        remove_scratch(&claims).unwrap();
    }

    #[test]
    fn of_several_ports_asked_for_together_none_is_claimed_when_one_of_them_is_claimed_already() {
        let _apart = apart_from_the_other_tests();
        let [lower, higher] = [(); 2].map(|()| port_for_one_test().get());
        let claims = claims_of_its_own();
        assert!(ports_claimed_in(&claims, &BTreeSet::from([higher])));

        assert!(!ports_claimed_in(&claims, &BTreeSet::from([lower, higher])));

        assert!(ports_claimed_in(&claims, &BTreeSet::from([lower])));
        remove_scratch(&claims).unwrap();
    }

    /// Requires that no claim is given of a port while the socket the caller binds at it is held, and one once it is not.
    #[track_caller]
    fn require_no_claim_while_held<Socket>(
        claims: &Path,
        holder: &str,
        bind: impl FnOnce(u16) -> io::Result<Socket>,
    ) {
        let port = port_for_one_test().get();
        let held = bind(port).unwrap();
        assert!(
            !ports_claimed_in(claims, &BTreeSet::from([port])),
            "claimed beside {holder}"
        );
        drop(held);
        assert!(
            ports_claimed_in(claims, &BTreeSet::from([port])),
            "not claimed once {holder} was gone"
        );
    }

    #[test]
    fn a_port_that_another_program_holds_is_given_to_no_test() {
        let _apart = apart_from_the_other_tests();
        let claims = claims_of_its_own();

        require_no_claim_while_held(&claims, "UDP on every IPv4 address", |port| {
            UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port))
        });
        require_no_claim_while_held(&claims, "UDP on 127.0.0.1", |port| {
            UdpSocket::bind((Ipv4Addr::LOCALHOST, port))
        });
        require_no_claim_while_held(&claims, "TCP on every IPv4 address", |port| {
            TcpListener::bind((Ipv4Addr::UNSPECIFIED, port))
        });
        require_no_claim_while_held(&claims, "TCP on 127.0.0.1", |port| {
            TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        });
        if UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).is_ok() {
            require_no_claim_while_held(&claims, "UDP on ::1", |port| {
                UdpSocket::bind((Ipv6Addr::LOCALHOST, port))
            });
        }

        remove_scratch(&claims).unwrap();
    }

    /// What is said when a claim of the port is refused outright for the directory the claims would be kept in.
    #[track_caller]
    fn refusal_of_the_claims_directory(claims: &Path, port: u16) -> String {
        let refused =
            std::panic::catch_unwind(|| ports_claimed_in(claims, &BTreeSet::from([port])))
                .expect_err("a claim was answered");
        refused.downcast_ref::<String>().unwrap().clone()
    }

    #[test]
    fn claims_are_kept_in_no_directory_that_others_may_write_to_and_behind_no_link() {
        let _apart = apart_from_the_other_tests();
        let port = port_for_one_test().get();
        let scratch = claims_of_its_own();
        let open_to_all = scratch.join("open-to-all");
        fs::create_dir(&open_to_all).unwrap();
        fs::set_permissions(&open_to_all, fs::Permissions::from_mode(OPEN_TO_ALL)).unwrap();
        let private = scratch.join("private");
        assert!(ports_claimed_in(&private, &BTreeSet::from([port])));
        let linked = scratch.join("linked");
        symlink(&private, &linked).unwrap();

        let of_the_open_one = refusal_of_the_claims_directory(&open_to_all, port);
        let of_the_link = refusal_of_the_claims_directory(&linked, port);

        assert_eq!(
            fs::metadata(&private).unwrap().permissions().mode() & PERMISSION_BITS,
            OWNER_ALONE
        );
        assert!(
            of_the_open_one.contains("grants access to group or other"),
            "{of_the_open_one}"
        );
        assert!(of_the_link.contains("a symbolic link"), "{of_the_link}");
        remove_scratch(&scratch).unwrap();
    }

    #[test]
    fn a_claim_leaves_what_stands_in_the_ports_file_as_it_was() {
        let _apart = apart_from_the_other_tests();
        let [first, second] = [(); 2].map(|()| port_for_one_test().get());
        let claims = claims_of_its_own();
        assert!(ports_claimed_in(&claims, &BTreeSet::from([first])));
        let file = claims.join(second.to_string());
        fs::write(&file, "what stood here").unwrap();

        assert!(ports_claimed_in(&claims, &BTreeSet::from([second])));

        assert_eq!(fs::read_to_string(&file).unwrap(), "what stood here");
        remove_scratch(&claims).unwrap();
    }
}
