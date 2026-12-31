//! The commands of estafette that ask the keeper, and the word by which it runs them, points 9 to 12 of spec/the-program-keeps-no-identity-file.md, through both shipped programs.

use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;

use super::*;
use crate::home::{
    A_CHECK_FAILED, ESTAFETTE_BESIDE_THE_KEEPER, INVITATION_VARIABLE, NETWORK_VARIABLE,
};
use crate::printed_core_limit::PRINTS_ITS_CORE_LIMIT;
use crate::process_limits::{
    CORE_LIMIT_WITHOUT_A_DUMP, RAISED_CORE_LIMIT, UNRAISABLE_CORE_LIMIT, under_core_limit,
};
use crate::programs::KeeperBesideAScript;

const NO_DEBUG: &str = "--no-debug";
const FAILURE: i32 = 1;
/// The commands that the keeper runs, as it tells them.
const COMMANDS_THAT_TAKE_A_KEEPER: &str =
    "mcp, doctor, show-peers, test-send, tail, run-infrastructure";
/// What an estafette does that tells what it was given on every stream and ends in a way of its own.
const TELLS_WHAT_IT_WAS_GIVEN: &str = "printf '<%s>' \"$@\"\ncat\necho 'a word beside' >&2\nexit 7";
/// What an estafette does that ends in a way of its own once it is asked to, which blocks the signals but where it waits for one, so that none comes between its first line and its wait, as in a shell.
const ENDS_ONCE_ASKED_TO: &str = r#"exec perl -e '
use POSIX ":signal_h";
my $asked = 0;
$SIG{$_} = sub { $asked = 1 } for qw(HUP INT TERM);
sigprocmask(SIG_BLOCK, POSIX::SigSet->new(SIGHUP, SIGINT, SIGTERM));
$| = 1;
print "started\n";
sigsuspend(POSIX::SigSet->new) until $asked;
print "asked\n";
exit 5;
'"#;

/// What a command told and how it ended.
#[derive(Debug, PartialEq, Eq)]
struct Told {
    status: Option<i32>,
    output: String,
    diagnostics: String,
}

impl Told {
    /// What the ended command told.
    fn by(ended: &Output) -> Self {
        let text = |stream: &[u8]| String::from_utf8(stream.to_vec()).unwrap();
        Self {
            status: ended.status.code(),
            output: text(&ended.stdout),
            diagnostics: text(&ended.stderr),
        }
    }

    /// The output alone of a command that ended well and told nothing beside it.
    #[track_caller]
    fn output_alone(self) -> String {
        assert_eq!((self.status, self.diagnostics.as_str()), (Some(0), ""));
        self.output
    }
}

impl Home {
    /// What the keeper tells that runs the command.
    fn told_through_the_keeper(&self, command: &str, words: &[&str]) -> Told {
        let words = [&["run", command, NO_DEBUG], words].concat();
        Told::by(
            &self
                .command(Path::new(KEEPER), &words)
                .output_within(COMMAND_ENDS_WITHIN)
                .unwrap(),
        )
    }

    /// The output of the program run to its end, its standard input closed.
    fn output_of(&self, program: &Path, arguments: &[&str]) -> Output {
        self.command(program, arguments)
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap()
    }
}

#[test]
fn see_and_reach_the_members_that_it_keeps_wherever_their_cards_are_and_name_it_in_their_advice() {
    let default_place = Home::empty("run-default");
    let apart = Home::empty("run-apart");
    let cards = apart.root.join("cards of anna").display().to_string();
    let apart = apart.with_variable(CARDS_VARIABLE, &cards);
    let cards_of_every_network = default_place.root.join(CARDS_OF_EVERY_NETWORK_FROM_HOME);
    for (home, cards) in [
        (default_place, cards_of_every_network),
        (apart, PathBuf::from(cards)),
    ] {
        let mut anna = home.session_beside_the_keeper();
        anna.join(&json!({"name": "anna", "new": true}));

        assert_eq!(
            home.told_through_the_keeper("show-peers", &[])
                .output_alone(),
            "anna\tonline\tfalse\t{}\n"
        );
        let delivered = home
            .told_through_the_keeper("test-send", &["anna", "hello"])
            .output_alone();
        assert!(delivered.starts_with("delivered\t"), "{delivered}");
        assert!(delivered.ends_with("\tfalse\n"), "{delivered}");
        assert_eq!(delivered.lines().count(), 1, "{delivered}");
        assert!(cards.join("local/operator.key").is_file());
        assert_eq!(
            home.told_through_the_keeper("test-send", &["ben", "hello"]),
            Told {
                status: Some(FAILURE),
                output: String::new(),
                diagnostics: format!(
                    "the message was not delivered: No present member has that name, so nothing was sent. `estafette show-peers --keeper '{KEEPER}'` lists who is in the network now.\n"
                ),
            }
        );
        let checked = home.told_through_the_keeper("doctor", &[]).output_alone();
        let [network, relays, peers] = checked.lines().collect::<Vec<_>>()[..] else {
            panic!("{checked}");
        };
        assert_eq!(
            network,
            "network\tpass\thanded over by the keeper; hosts named: 0"
        );
        assert_eq!(
            relays,
            "relays\tpass\tthe network names no host, so its sessions meet only here. To meet sessions elsewhere, join their network by its invitation (`ESTAFETTE_INVITATION`, or `estafette-keeper network join '<invitation>'`), or give this one a host"
        );
        assert_eq!(peers, "peers\tpass\tpeers seen by the observer: 1");
    }
}

#[test]
fn list_nobody_and_leave_no_file_but_the_networks_where_nobody_is() {
    let home = Home::empty("run-nobody");

    let shown = home.told_through_the_keeper("show-peers", &[]);

    assert_eq!(shown.output_alone(), "");
    assert_eq!(
        home.files().into_keys().collect::<Vec<_>>(),
        [home.owner_key_file("local"), home.network_file("local")]
            .map(|file| file.strip_prefix(&home.root).unwrap().to_owned())
    );
}

#[test]
fn are_run_on_the_streams_of_the_keeper_with_every_word_as_it_was_typed_and_end_as_they_end() {
    let home = Home::empty("run-words");
    let programs = KeeperBesideAScript::that_does(TELLS_WHAT_IT_WAS_GIVEN);
    let handed = home.root.join("handed");
    fs::write(&handed, "handed on").unwrap();

    for command in COMMANDS_THAT_TAKE_A_KEEPER.split(", ") {
        let ended = home
            .command(
                &programs.keeper,
                &["run", command, "ben", "two words", "--help", "--", "-x"],
            )
            .stdin(File::open(&handed).unwrap())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .ended_within(COMMAND_ENDS_WITHIN)
            .unwrap();
        let told = Told::by(&ended);

        assert_eq!(
            told,
            Told {
                status: Some(7),
                output: format!(
                    "<{command}><--keeper><{}><ben><two words><--help><--><-x>handed on",
                    programs.keeper.display()
                ),
                diagnostics: "a word beside\n".to_owned(),
            }
        );
    }
}

/// Starts the keeper on the arguments beside an estafette that ends once it is asked to, asks the keeper so by the signal, and tells what was told after the line by which that estafette has started.
fn told_after_a_signal(tag: &str, arguments: &[&str], signal: Signal) -> (Option<i32>, String) {
    let home = Home::empty(tag)
        .with_networks(&["local"])
        .with_variable("PATH", "/usr/bin:/bin");
    let programs = KeeperBesideAScript::that_does(ENDS_ONCE_ASKED_TO);
    if arguments == ["doctor"] {
        fs::set_permissions(
            home.network_file("local"),
            Permissions::from_mode(PRIVATE_FILE_MODE | 0o044),
        )
        .unwrap();
    }
    let mut running = home.started_as_the_keeper(
        home.command(&programs.keeper, arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null()),
    );
    let mut output = BufReader::new(running.standard_output.take().unwrap());
    let (told, telling) = mpsc::channel();
    let reading = std::thread::spawn(move || {
        let mut line = String::new();
        while output.read_line(&mut line).unwrap() > 0 {
            told.send(std::mem::take(&mut line)).unwrap();
        }
    });
    while telling.recv_timeout(ANSWERS_WITHIN).unwrap() != "started\n" {}

    running.asked_to_end_by(|process_id, _input| {
        kill(Pid::from_raw(i32::try_from(process_id).unwrap()), signal).unwrap();
    });
    let ended = output_of_a_started_program(running, COMMAND_ENDS_WITHIN).unwrap();
    reading.join().unwrap();
    (ended.status.code(), telling.iter().collect())
}

#[test]
fn run_under_the_core_limit_of_the_keeper_with_which_a_crash_writes_none_of_its_memory() {
    let home = Home::empty("core-limit");
    let programs = KeeperBesideAScript::that_does(PRINTS_ITS_CORE_LIMIT);
    let run = home.command(&programs.keeper, &["run", "mcp"]);

    let told = under_core_limit(RAISED_CORE_LIMIT, &run)
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();

    assert_eq!(
        Told::by(&told).output,
        format!("{CORE_LIMIT_WITHOUT_A_DUMP}\n")
    );
}

#[test]
fn are_asked_of_a_keeper_that_a_core_limit_it_may_not_raise_neither_ends_nor_has_tell_of_it() {
    let home = Home::empty("core-limit-set");
    let version = home.command(Path::new(KEEPER), &["--version"]);

    let told = under_core_limit(UNRAISABLE_CORE_LIMIT, &version)
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();

    assert_eq!(
        Told::by(&told),
        Told::by(&home.output_of(Path::new(KEEPER), &["--version"]))
    );
}

#[test]
fn get_the_signals_that_the_keeper_gets_and_their_end_is_its_own() {
    for signal in [Signal::SIGHUP, Signal::SIGINT, Signal::SIGTERM] {
        assert_eq!(
            told_after_a_signal("run-signal", &["run", "tail"], signal),
            (Some(5), "asked\n".to_owned()),
            "{signal}"
        );
        assert_eq!(
            told_after_a_signal("doctor-signal", &["doctor"], signal),
            (Some(A_CHECK_FAILED), "asked\n".to_owned()),
            "{signal}"
        );
    }
}

#[test]
fn are_found_beside_the_keeper_else_on_the_path_and_where_it_looked_is_told_where_there_are_none() {
    let programs = KeeperBesideAScript::that_does("echo beside");
    let elsewhere = KeeperBesideAScript::that_does("echo 'on the path'");
    let empty = Home::empty("run-empty");
    let not_startable = Home::empty("run-not-startable");
    fs::write(not_startable.root.join(ESTAFETTE_BESIDE_THE_KEEPER), "").unwrap();
    let a_directory = Home::empty("run-directory");
    fs::create_dir(a_directory.root.join(ESTAFETTE_BESIDE_THE_KEEPER)).unwrap();
    let path = [
        &*empty.root,
        &not_startable.root,
        &a_directory.root,
        &elsewhere.directory,
    ]
    .map(|directory| directory.display().to_string())
    .join(":");
    let home = Home::empty("run-found").with_variable("PATH", &format!("here:{path}"));
    let run = |home: &Home| Told::by(&home.output_of(&programs.keeper, &["run", "doctor"]));

    assert_eq!(run(&home).output, "beside\n");
    fs::remove_file(programs.directory.join(ESTAFETTE_BESIDE_THE_KEEPER)).unwrap();
    assert_eq!(run(&home).output, "on the path\n");
    fs::remove_file(elsewhere.directory.join(ESTAFETTE_BESIDE_THE_KEEPER)).unwrap();
    let told = run(&home);

    assert_eq!(
        told,
        Told {
            status: Some(FAILURE),
            output: String::new(),
            diagnostics: format!(
                "found no program `estafette`: neither beside this one, in {}, nor in a directory of PATH: {}\n",
                programs.directory.display(),
                path.replace(':', ", ")
            ),
        }
    );
    assert_eq!(
        run(&Home::empty("run-pathless")).diagnostics,
        format!(
            "found no program `estafette`: neither beside this one, in {}, nor in a directory of PATH\n",
            programs.directory.display()
        )
    );
}

#[test]
fn are_told_of_where_they_cannot_be_started_and_leave_the_doctor_its_own_end() {
    let programs = KeeperBesideAScript::that_does("echo started");
    let estafette = programs.directory.join(ESTAFETTE_BESIDE_THE_KEEPER);
    fs::write(&estafette, "#!/nowhere/sh\n").unwrap();
    let at_fault = Home::empty("run-unstartable").with_networks(&["local"]);
    at_fault.break_the_local_network();
    let why = format!(
        "cannot start {}: No such file or directory (os error 2)\n",
        estafette.display()
    );

    let run = Told::by(&at_fault.output_of(&programs.keeper, &["run", "doctor"]));
    let checked = Told::by(&at_fault.output_of(&programs.keeper, &["doctor"]));

    assert_eq!((run.status, &run.diagnostics), (Some(FAILURE), &why));
    assert_eq!(
        (checked.status, &checked.diagnostics),
        (Some(A_CHECK_FAILED), &why)
    );
}

#[test]
fn are_refused_by_name_before_anything_starts_where_they_take_no_keeper() {
    let home = Home::empty("run-refused");
    let programs = KeeperBesideAScript::that_does("echo started");

    for refused in [
        "list-cards",
        "network",
        "run-prepared-host",
        "--no-debug",
        "",
    ] {
        let told = Told::by(&home.output_of(&programs.keeper, &["run", refused, "doctor"]));

        assert_eq!(told.status, Some(NO_VERB_ASKED), "{told:?}");
        assert_eq!(told.output, "");
        assert!(
            told.diagnostics.starts_with(&format!(
                "error: '{refused}' is no command that takes `--keeper`, so nothing was started; those that do: {COMMANDS_THAT_TAKE_A_KEEPER}\n"
            )),
            "{told:?}"
        );
    }
    let unnamed = Told::by(&home.output_of(&programs.keeper, &["run"]));
    assert_eq!(unnamed.status, Some(NO_VERB_ASKED));
    assert_eq!(unnamed.output, "");
    let help = Told::by(&home.output_of(&programs.keeper, &["run", "--help"]));
    assert!(
        help.output.contains(COMMANDS_THAT_TAKE_A_KEEPER),
        "{help:?}"
    );

    let secret = Told::by(&home.output_of(&programs.keeper, &["run", LINE_WITH_A_SECRET]));
    assert_eq!(secret.status, Some(NO_VERB_ASKED));
    assert!(
        secret
            .diagnostics
            .contains("is no command that takes `--keeper`"),
        "{secret:?}"
    );
    assert_no_long_digits_in(&secret.diagnostics);
}

#[test]
fn stand_beneath_the_lines_of_its_own_doctor_which_fails_where_a_check_of_either_failed() {
    let sound = Home::empty("doctor-sound").with_networks(&["local"]);
    let at_fault = Home::empty("doctor-at-fault").with_networks(&["local"]);
    at_fault.break_the_local_network();
    for (home, of_estafette, status) in [
        (&sound, 0, 0),
        (&sound, A_CHECK_FAILED, A_CHECK_FAILED),
        (&sound, FAILURE, FAILURE),
        (&at_fault, 0, A_CHECK_FAILED),
        (&at_fault, A_CHECK_FAILED, A_CHECK_FAILED),
    ] {
        let programs =
            KeeperBesideAScript::that_does(&format!("printf '<%s>' \"$@\"\nexit {of_estafette}"));

        let told = Told::by(&home.output_of(&programs.keeper, &["doctor"]));

        assert_eq!(told.status, Some(status), "{told:?}");
        assert_eq!(told.diagnostics, "");
        let (own, beneath) = told.output.rsplit_once('\n').unwrap();
        assert!(own.starts_with("config\t"), "{own}");
        assert!(own.contains("\nothers\t"), "{own}");
        assert_eq!(
            beneath,
            format!("<doctor><--keeper><{}>", programs.keeper.display())
        );
    }
}

#[test]
fn tell_of_the_relays_and_the_members_in_one_report_of_its_doctor() {
    const ITS_OWN_LINES: usize = 8;
    let home = Home::empty("doctor-whole");
    let mut anna = home.session_beside_the_keeper();
    anna.join(&json!({"name": "anna", "new": true}));

    let told = Told::by(&home.output_of(Path::new(KEEPER), &["doctor"]));

    assert_eq!(told.status, Some(0), "{told:?}");
    let checks: Vec<&str> = told
        .output
        .lines()
        .map(|line| line.split('\t').next().unwrap())
        .collect();
    assert_eq!(checks.len(), ITS_OWN_LINES + 3);
    assert_eq!(checks[ITS_OWN_LINES..], ["network", "relays", "peers"]);
}

#[test]
fn are_not_run_by_its_doctor_where_no_network_is_and_none_is_handed_or_named_so_that_none_is_made()
{
    let programs = KeeperBesideAScript::that_does("echo started");
    let run_doctor = |home: &Home| Told::by(&home.output_of(&programs.keeper, &["doctor"]));

    let nothing_here = Home::empty("doctor-none");
    let told = run_doctor(&nothing_here);
    assert_eq!(told.status, Some(0));
    assert!(!told.output.contains("started"), "{told:?}");
    assert_eq!(nothing_here.paths_with_modes(), []);

    let invitation = Home::empty("doctor-inviting")
        .with_networks(&["office"])
        .invitation_to("office");
    let handed = Home::empty("doctor-handed").with_variable(INVITATION_VARIABLE, &invitation);
    assert!(run_doctor(&handed).output.ends_with("\nstarted\n"));
    let named = Home::empty("doctor-of-a-name").with_variable(NETWORK_VARIABLE, "office");
    assert!(run_doctor(&named).output.ends_with("\nstarted\n"));
}

#[test]
fn print_a_new_network_that_the_keeper_keeps_and_every_reader_of_its_network_takes() {
    let maker = Home::empty("make-network");
    let made = maker.output_of(&estafette_program(), &["make-network"]);
    let another = maker.output_of(&estafette_program(), &["make-network"]);

    assert!(made.status.success());
    assert_eq!(told_by(&made), "");
    assert_eq!(maker.paths_with_modes(), []);
    let text = printed_by(&made);
    assert!(text != printed_by(&another), "one network was made twice");
    let network = NetworkConfig::of_text(Path::new("made"), &text.0).unwrap();
    assert_eq!(network.hosts, []);

    let home = Home::empty("make-network-kept");
    let kept = home.keep_network(text.0.as_bytes());
    assert!(kept.status.success(), "{}", told_by(&kept));
    assert_eq!(home.network_text("local"), text);
    assert_eq!(
        printed_by(&home.keeper(&["network"])),
        Unshown(naming("local", &text.0))
    );
    let shown = home.told_through_the_keeper("show-peers", &[]);
    assert_eq!(
        shown,
        Told {
            status: Some(0),
            output: String::new(),
            diagnostics: String::new(),
        }
    );
}
