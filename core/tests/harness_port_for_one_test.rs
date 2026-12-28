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

/// The rule by which a test is given a port, held to in processes of their own, with three ways of losing one searched for in every source.
#[cfg(test)]
mod a_port_for_one_test {
    use std::collections::BTreeSet;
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
    use super::port_for_one_test::{
        PORTS_NOBODY_ELSE_HANDS_OUT, port_for_one_test, ports_claimed_in,
    };
    use super::remove_scratch::remove_scratch;
    use super::this_process_directory::fresh_directory_of_this_process_in;

    /// The variable that makes a test of this file do the part of a child process, started by the test itself.
    const RUNS_AS_A_CHILD: &str = "ESTAFETTE_TEST_RUNS_AS_A_CHILD_THAT_TAKES_PORTS";
    /// How many processes take ports at once.
    const PROCESSES_AT_ONCE: usize = 16;
    /// How many ports each of them takes, enough that the old helpers' arithmetic, which stood the first ports of neighboring ids 37 or 1 apart, gives a port twice to two ids at most three apart, though arithmetic that stands ids further apart passes.
    const PORTS_EACH_TAKES: usize = 128;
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
    /// The one source that may probe a port, the home of the rule, which then holds the port by a claim.
    const HOME_OF_THE_RULE: &str = "tests/common/port_for_one_test.rs";
    /// The rule a function breaks that binds port 0 and gives back a port or an address alone.
    const GIVEN_BACK_WITHOUT_ITS_SOCKET: &str = "a function binds port 0 and gives back a bare port number or an address without the socket";
    /// The rule a statement breaks that reads or probes a socket it binds.
    const READ_OR_PROBED_WHERE_BOUND: &str =
        "a socket is read or probed in the statement that binds it";
    /// The rule a statement breaks that does arithmetic on the id of a process.
    const MADE_FROM_A_PROCESS_ID: &str = "arithmetic is done on a process's id";
    /// The characters that end a statement.
    const ENDS_A_STATEMENT: [char; 3] = [';', '{', '}'];
    /// What binds a socket that has a port.
    const BINDS_A_PORT: [&str; 3] = ["UdpSocket::bind(", "TcpListener::bind(", ".bind(SocketAddr"];
    /// How a bind spells port 0, which asks for any port.
    const ASKS_FOR_ANY_PORT: [&str; 4] = [",0))", ",0,)", "LOOPBACK_ANY_PORT", ":0\")"];
    /// What reads a socket's port or address.
    const READS_THE_ADDRESS: &str = ".local_addr(";
    /// What asks only whether a socket could be bound.
    const ASKS_WHETHER_IT_BOUND: [&str; 2] = [".is_ok()", ".is_err()"];
    /// The words that may stand before `fn` where a function starts.
    const BEFORE_A_FUNCTION: [&str; 4] = ["pub", "const", "async", "unsafe"];
    /// The types that hold a port number or an address alone.
    const A_PORT_OR_AN_ADDRESS: [&str; 10] = [
        "u16",
        "NonZeroU16",
        "SocketAddr",
        "SocketAddrV4",
        "SocketAddrV6",
        "String",
        "RelayUrl",
        "Url",
        "EndpointAddr",
        "TransportAddr",
    ];
    /// The types that are a socket.
    const SOCKETS: [&str; 3] = ["UdpSocket", "TcpListener", "TcpSocket"];
    /// What reads the id of this process.
    const PROCESS_ID: &str = "process::id()";
    /// What may stand between an id and the arithmetic done on it.
    const AFTER_AN_ID_AS_PART_OF_IT: [&str; 6] =
        [")", ".unwrap()", ".into()", "asu16", "asu32", "asu64"];
    /// What may stand between arithmetic and the id it is done on.
    const BEFORE_AN_ID_AS_PART_OF_IT: [&str; 6] = [
        "(",
        "std::",
        "u16::try_from",
        "u32::from",
        "u64::from",
        "usize::try_from",
    ];
    /// The arithmetic that may follow a number.
    const ARITHMETIC_AFTER_A_NUMBER: [&str; 15] = [
        "+",
        "-",
        "*",
        "/",
        "%",
        "<<",
        ">>",
        "^",
        ".wrapping_",
        ".checked_",
        ".saturating_",
        ".overflowing_",
        ".rem_euclid(",
        ".div_euclid(",
        ".pow(",
    ];
    /// The arithmetic operators that may precede a number.
    const ARITHMETIC_BEFORE_A_NUMBER: [char; 6] = ['+', '-', '*', '/', '%', '^'];

    /// The statements of the lines, each written without blanks, with the number of the line it starts at.
    fn statements_of(lines: &[&str]) -> Vec<(usize, String)> {
        let mut statements = Vec::new();
        let mut written = String::new();
        let mut started_at = 0;
        for (number, line) in (1..).zip(lines) {
            for character in line.chars().filter(|character| !character.is_whitespace()) {
                if ENDS_A_STATEMENT.contains(&character) {
                    statements.push((started_at, std::mem::take(&mut written)));
                } else {
                    if written.is_empty() {
                        started_at = number;
                    }
                    written.push(character);
                }
            }
        }
        statements.push((started_at, written));
        statements
    }

    /// Whether the statement binds a socket that has a port.
    fn binds_a_port(statement: &str) -> bool {
        BINDS_A_PORT.iter().any(|bind| statement.contains(bind))
    }

    /// Whether the statement binds a socket and reads it, or asks whether a chosen port could be bound.
    fn reads_or_probes_what_it_binds(statement: &str) -> bool {
        binds_a_port(statement)
            && (statement.contains(READS_THE_ADDRESS)
                || ASKS_WHETHER_IT_BOUND
                    .iter()
                    .any(|ask| statement.contains(ask))
                    && !ASKS_FOR_ANY_PORT.iter().any(|any| statement.contains(any)))
    }

    /// What is left of the text once each of the parts is taken off one of its ends for as long as one stands there.
    fn without_the_parts<'text>(
        mut text: &'text str,
        parts: &[&str],
        taken_off: fn(&'text str, &str) -> Option<&'text str>,
    ) -> &'text str {
        while let Some(rest) = parts.iter().find_map(|part| taken_off(text, part)) {
            text = rest;
        }
        text
    }

    /// Whether the statement does arithmetic on the id of a process where it reads it.
    fn does_arithmetic_on_a_process_id(statement: &str) -> bool {
        let around: Vec<&str> = statement.split(PROCESS_ID).collect();
        around.windows(2).any(|pair| {
            let before = without_the_parts(pair[0], &BEFORE_AN_ID_AS_PART_OF_IT, |text, part| {
                text.strip_suffix(part)
            });
            let after = without_the_parts(pair[1], &AFTER_AN_ID_AS_PART_OF_IT, |text, part| {
                text.strip_prefix(part)
            });
            before.ends_with(ARITHMETIC_BEFORE_A_NUMBER)
                || ARITHMETIC_AFTER_A_NUMBER
                    .iter()
                    .any(|arithmetic| after.starts_with(arithmetic))
        })
    }

    /// The lines of the function that the first of the lines starts, none when it starts none.
    fn function_started_by<'lines, 'source>(
        lines: &'lines [&'source str],
    ) -> Option<&'lines [&'source str]> {
        let first = lines.first()?.trim_end();
        let indented = first.trim_start();
        let (before, _) = indented.split_once("fn ")?;
        let starts_one = before.is_empty()
            || BEFORE_A_FUNCTION
                .iter()
                .any(|word| before.starts_with(word));
        if !starts_one {
            return None;
        }
        if first.ends_with(['}', ';']) {
            return lines.get(..1);
        }
        let indentation = first.strip_suffix(indented)?;
        let closing = format!("{indentation}}}");
        let closed_at = lines.iter().position(|line| line.trim_end() == closing)?;
        lines.get(..=closed_at)
    }

    /// Whether the function binds port 0 and gives back a port number or an address with no socket beside it.
    fn gives_back_without_its_socket(function: &[&str]) -> bool {
        let binds_any_port = statements_of(function).iter().any(|(_, statement)| {
            binds_a_port(statement) && ASKS_FOR_ANY_PORT.iter().any(|any| statement.contains(any))
        });
        let written: String = function
            .iter()
            .flat_map(|line| line.chars())
            .filter(|character| !character.is_whitespace())
            .collect();
        let signature = written
            .split_once('{')
            .map_or(&*written, |(start, _)| start);
        let given_back = signature.rsplit_once(")->").map_or("", |(_, given)| given);
        let named: Vec<&str> = given_back
            .split(|character: char| !character.is_alphanumeric() && character != '_')
            .collect();
        binds_any_port
            && named.iter().any(|name| A_PORT_OR_AN_ADDRESS.contains(name))
            && !named.iter().any(|name| SOCKETS.contains(name))
    }

    /// The line and the rule of each place where a function binds port 0 and gives back a bare port number or an address without the socket, where a socket is read or probed in the statement that binds it, or where arithmetic is done on a process's id in the statement that reads it, and no other way of losing a port.
    fn ports_let_go_in(source: &str) -> Vec<(usize, &'static str)> {
        let lines: Vec<&str> = source.lines().collect();
        let of_functions = (1..).zip(0..lines.len()).filter_map(|(number, at)| {
            let function = function_started_by(lines.get(at..)?)?;
            gives_back_without_its_socket(function)
                .then_some((number, GIVEN_BACK_WITHOUT_ITS_SOCKET))
        });
        let of_statements = statements_of(&lines)
            .into_iter()
            .filter_map(|(number, statement)| {
                if reads_or_probes_what_it_binds(&statement) {
                    Some((number, READ_OR_PROBED_WHERE_BOUND))
                } else if does_arithmetic_on_a_process_id(&statement) {
                    Some((number, MADE_FROM_A_PROCESS_ID))
                } else {
                    None
                }
            });
        of_functions.chain(of_statements).collect()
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
    fn no_source_loses_a_port_in_one_of_the_three_ways_the_search_refuses() {
        let package = Path::new(env!("CARGO_MANIFEST_DIR"));
        let sources = SEARCHED_DIRECTORIES
            .iter()
            .flat_map(|searched| rust_sources_beneath(&package.join(searched)));

        let (at_home, elsewhere): (Vec<String>, Vec<String>) = sources
            .flat_map(|source| {
                let named = source.strip_prefix(package).unwrap().display().to_string();
                ports_let_go_in(&fs::read_to_string(&source).unwrap())
                    .into_iter()
                    .map(move |(line, rule)| format!("{named}:{line}: {rule}"))
            })
            .partition(|found| found.starts_with(HOME_OF_THE_RULE));

        assert!(
            elsewhere.is_empty(),
            "take a port by port_for_one_test of {HOME_OF_THE_RULE}, or keep the socket with its number:\n{}",
            elsewhere.join("\n")
        );
        assert!(
            !at_home.is_empty(),
            "the search did not read {HOME_OF_THE_RULE}"
        );
    }

    #[test]
    fn the_search_refuses_three_ways_of_losing_a_port_and_passes_what_is_near_each() {
        let refused = [
            (
                concat!(
                    "fn free() -> u16 {\n let listener = TcpListener::",
                    "bind((host, 0)).unwrap();\n listener.local_addr().unwrap().port()\n}"
                ),
                (1, GIVEN_BACK_WITHOUT_ITS_SOCKET),
            ),
            (
                concat!(
                    "async fn served() -> io::Result<RelayUrl> {\n let listener = TcpListener::",
                    "bind((host, 0)).await?;\n serve(listener)\n}"
                ),
                (1, GIVEN_BACK_WITHOUT_ITS_SOCKET),
            ),
            (
                concat!(
                    "\nlet port = UdpSocket::",
                    "bind((host, 0))?.local_addr()?.port();"
                ),
                (2, READ_OR_PROBED_WHERE_BOUND),
            ),
            (
                concat!(
                    "ports.find(|port| TcpListener::",
                    "bind((host, *port)).is_ok());"
                ),
                (1, READ_OR_PROBED_WHERE_BOUND),
            ),
            (
                concat!(
                    "let port = 20_000 + u16::try_from(std::process::",
                    "id() % 100).unwrap();"
                ),
                (1, MADE_FROM_A_PROCESS_ID),
            ),
            (
                concat!("let port = lowest + std::process::", "id();"),
                (1, MADE_FROM_A_PROCESS_ID),
            ),
            (
                concat!("let drawn = clock ^ u64::from(std::process::", "id());"),
                (1, MADE_FROM_A_PROCESS_ID),
            ),
        ];
        let passed = [
            concat!(
                "fn held() -> (u16, TcpListener) {\n let listener = TcpListener::",
                "bind((host, 0)).unwrap();\n (listener.local_addr().unwrap().port(), listener)\n}"
            ),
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

        for (source, found) in refused {
            assert_eq!(ports_let_go_in(source), [found], "{source}");
        }
        for source in passed {
            assert_eq!(ports_let_go_in(source), [], "{source}");
        }
    }

    /// Held by each test of this file that takes a port, since a child one of them spawns holds a copy of every socket and lock of the others until it execs.
    static ONE_TEST_AT_A_TIME: Mutex<()> = Mutex::new(());

    /// Waits until no other test of this file that holds the guard runs, and keeps them waiting until the guard drops.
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
        assert!(
            distinct
                .iter()
                .all(|port| PORTS_NOBODY_ELSE_HANDS_OUT.contains(&port.get()))
        );
        for port in &distinct {
            UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port.get())).unwrap();
            TcpListener::bind((Ipv4Addr::LOCALHOST, port.get())).unwrap();
        }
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
