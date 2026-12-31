//! What is left of a keeper that never answers once estafette is ended while it waits for the answer: nothing.

use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{ExitStatus, Stdio};

use super::refused_or_failed::never_answering;
use super::*;
use crate::bounded_command::read_on_a_thread;

/// Each signal by which a harness ends a session.
const ENDING_SIGNALS: [Signal; 3] = [Signal::SIGINT, Signal::SIGTERM, Signal::SIGHUP];
/// Each signal that ends a command which a person types, whose terminal's end is left to what `nohup` says of it.
const SIGNALS_THAT_END_A_TYPED_COMMAND: [Signal; 2] = [Signal::SIGINT, Signal::SIGTERM];
/// The commands that take an interrupt as the end of their own look at the network, and so end by no signal then.
const TAKE_AN_INTERRUPT_THEMSELVES: [&str; 2] = ["show-peers", "tail"];
/// The event that ends the trace of a process that exits.
const EXITED: &str = "process.exited";
/// The event that ends the trace of a process that a signal ends, and that starts the stop of a session.
const SIGNAL_RECEIVED: &str = "process.signal_received";
/// The member that `test-send` is where no key was handed to it.
const TEST_SENDS_MEMBER: &str = "operator";
/// How the keeper ends that is asked for the key of a member it keeps and nobody holds.
const HANDED_OUT: i32 = 0;
/// How the keeper ends that is asked for the key of a member it does not keep.
const NOT_KEPT: i32 = 3;
/// Each verb that a session given a name asks at its start.
const ASKED_AT_A_START: [&str; 4] = ["network", "key", CARDS, MEMBERS];

/// What a keeper does that writes down its group, goes on starting children and never answers.
const GOES_ON_STARTING_CHILDREN: &str = "mkfifo \"$STAND_IN/silence\"\necho $$ > \"$STAND_IN/group\"\nstarted=0\nwhile [ $started -lt 60 ]; do\ncat <> \"$STAND_IN/silence\" &\nstarted=$((started + 1))\ndone\nwait";
/// How often a start is ended while its keeper starts children: a single kill left one behind in 93 of 300 such endings, so that these all miss it once in some thousands of runs.
const ENDED_AMID_CHILDREN: usize = 24;
/// How many of these starts run beside each other.
const BESIDE_EACH_OTHER: usize = 4;

/// A home whose keeper keeps anna and never answers at the verb.
fn silent_at(verb: &str, tag: &str) -> Home {
    let home = Home::empty(tag);
    home.type_to_the_keeper(&["create", "anna"]);
    home.with_keeper_doing(verb, &never_answering())
}

/// How a process ended, as its trace is to tell it.
#[derive(Clone, Copy)]
enum ToldEnd {
    ByItself,
    By(Signal),
}

impl ToldEnd {
    /// Whether the trace of the texts tells this end: an exit, whatever signal came before it, or the signal and no exit.
    fn is_told_in(self, texts: &[String]) -> bool {
        let is_told = |event: &str, field: &str| {
            texts
                .iter()
                .flat_map(|text| text.lines())
                .any(|line| line.contains(event) && line.contains(field))
        };
        let has_exited = is_told(EXITED, "");
        match self {
            Self::ByItself => has_exited,
            Self::By(signal) => !has_exited && is_told(SIGNAL_RECEIVED, signal.as_str()),
        }
    }
}

/// The exit code of an ended process, or the signal that ended it.
fn code_and_signal_of(ended: ExitStatus) -> (Option<i32>, Option<Signal>) {
    let signal = ended
        .signal()
        .map(|number| Signal::try_from(number).unwrap());
    (ended.code(), signal)
}

impl Home {
    /// Requires in the case that nothing that runs is left now of any run of the stand-in so far.
    fn assert_no_run_of_the_keeper_is_left(&self, case: &str) {
        for run in fs::read_dir(self.of_the_keeper().join(STAND_IN_RUNS)).unwrap() {
            let group = run.unwrap().file_name().to_string_lossy().parse().unwrap();
            assert!(
                has_nothing_that_runs(Pid::from_raw(group)),
                "{case}: {group}"
            );
        }
    }

    /// Whether the trace tells that the process ended so, and every file of it was cut to its last line.
    fn holds_a_whole_trace_of(&self, end: ToldEnd) -> bool {
        let texts = self.trace_texts();
        end.is_told_in(&texts)
            && texts
                .iter()
                .all(|text| text.is_empty() || text.ends_with('\n'))
    }
}

#[test]
fn leaves_no_keeper_behind_whichever_signal_ends_a_start_and_whatever_it_asks() {
    std::thread::scope(|scope| {
        for verb in ASKED_AT_A_START {
            for signal in ENDING_SIGNALS {
                scope.spawn(move || {
                    let home = silent_at(verb, "ended-start");
                    let mut anna = Session::start(
                        &mut home.command(
                            Path::new(ESTAFETTE),
                            &[
                                "mcp",
                                NO_DEBUG,
                                KEEPER_OPTION,
                                STAND_IN,
                                NAME_OPTION,
                                "anna",
                            ],
                        ),
                        home.root.join("anna.stderr"),
                        &home.root.programs,
                    );
                    home.wait_until_the_keeper_is_silent();
                    let signaled = Instant::now();

                    ask_to_end(&mut anna.child, signal);

                    let exit = anna.exit_in_time();
                    let took = signaled.elapsed();
                    home.assert_every_child_ends();
                    assert!(
                        exit.is_some_and(|exit| exit.success()),
                        "{verb} {signal}: {exit:?}"
                    );
                    assert!(took < ENDS_WITHIN, "{verb} {signal}: {took:?}");
                });
            }
        }
    });
}

#[test]
fn leaves_no_keeper_behind_whichever_signal_ends_a_command_that_a_person_types() {
    let typed: [(&str, &[&str], &str); 5] = [
        ("doctor", &[], "network"),
        ("show-peers", &[], "network"),
        ("tail", &[], "network"),
        ("test-send", &["anna", "hello"], "network"),
        ("test-send", &["anna", "hello"], "key"),
    ];
    std::thread::scope(|scope| {
        for (command, words, verb) in typed {
            for signal in SIGNALS_THAT_END_A_TYPED_COMMAND {
                scope.spawn(move || {
                    let home = silent_at(verb, "ended-typed");
                    let arguments = [&[command, KEEPER_OPTION, STAND_IN], words].concat();
                    let mut running = StartedProgram::spawned(
                        home.command(Path::new(ESTAFETTE), &arguments)
                            .stdin(Stdio::null())
                            .stdout(Stdio::null())
                            .stderr(Stdio::null()),
                        command,
                        &home.root.programs,
                    )
                    .unwrap();
                    home.wait_until_the_keeper_is_silent();

                    ask_to_end(&mut running, signal);

                    let ended = running
                        .exit_within(COMMAND_ENDS_WITHIN)
                        .unwrap_or_else(|unended| panic!("{command} {verb} {signal}: {unended}"));
                    home.assert_every_child_ends();
                    let takes_it_itself =
                        signal == Signal::SIGINT && TAKE_AN_INTERRUPT_THEMSELVES.contains(&command);
                    let (expected, told_end) = if takes_it_itself {
                        ((Some(1), None), ToldEnd::ByItself)
                    } else {
                        ((None, Some(signal)), ToldEnd::By(signal))
                    };
                    assert_eq!(
                        ended.map(code_and_signal_of),
                        Some(expected),
                        "{command} {verb} {signal}: {ended:?}"
                    );
                    assert!(
                        home.holds_a_whole_trace_of(told_end),
                        "{command} {verb} {signal}"
                    );
                });
            }
        }
    });
}

#[test]
fn doctor_and_test_send_end_by_the_signal_once_their_keeper_has_ended_and_their_trace_is_whole() {
    type AtWork = fn(&Home) -> bool;
    type Sending = fn(u32, Signal);
    let typed: [(&str, &[&str], AtWork, i32); 2] = [
        (
            "doctor",
            &[],
            |home| home.times_asked(MEMBERS) > 0,
            NOT_KEPT,
        ),
        (
            "test-send",
            &["ben", "hello"],
            |home| home.end_of_a_look_at(TEST_SENDS_MEMBER) == Some(HELD_BY_A_LIVING_SESSION),
            HANDED_OUT,
        ),
    ];
    let sent: [(&str, Sending); 2] = [
        ("to it alone", send_signal),
        ("to its group", send_signal_to_its_group),
    ];
    std::thread::scope(|scope| {
        for (command, words, is_at_work, end_of_a_look_after) in typed {
            for signal in SIGNALS_THAT_END_A_TYPED_COMMAND {
                for (to_whom, send) in sent {
                    scope.spawn(move || {
                        let row = format!("{command} {signal} {to_whom}");
                        let home = Home::empty("ended-at-work");
                        let arguments = [&[command, KEEPER_OPTION, STAND_IN], words].concat();
                        let mut running = StartedProgram::spawned(
                            home.command(Path::new(ESTAFETTE), &arguments)
                                .process_group(0)
                                .stdin(Stdio::null())
                                .stdout(Stdio::piped())
                                .stderr(Stdio::null()),
                            command,
                            &home.root.programs,
                        )
                        .unwrap();
                        found_in_time(&format!("{row} at work beside its keeper"), || {
                            is_at_work(&home).then_some(())
                        });

                        let its_output = read_on_a_thread(running.standard_output.take());
                        running.asked_to_end_by(|process_id, _input| send(process_id, signal));

                        let closed_at_its_end = its_output.recv_timeout(COMMAND_ENDS_WITHIN);
                        assert!(closed_at_its_end.is_ok(), "{row} still holds its output");
                        home.assert_no_run_of_the_keeper_is_left(&row);
                        let ended = running
                            .exit_within(COMMAND_ENDS_WITHIN)
                            .unwrap_or_else(|unended| panic!("{row}: {unended}"));
                        assert!(home.holds_a_whole_trace_of(ToldEnd::By(signal)), "{row}");
                        assert_eq!(
                            home.end_of_a_look_at(TEST_SENDS_MEMBER),
                            Some(end_of_a_look_after),
                            "{row}"
                        );
                        assert_eq!(
                            ended.map(code_and_signal_of),
                            Some((None, Some(signal))),
                            "{row}: {ended:?}"
                        );
                    });
                }
            }
        }
    });
}

#[test]
fn leaves_no_child_behind_that_its_keeper_starts_as_it_is_ended() {
    let end_a_start = || {
        let home =
            Home::empty("ended-amid").with_keeper_doing("network", GOES_ON_STARTING_CHILDREN);
        let mut anna = Session::start(
            &mut home.command(
                Path::new(ESTAFETTE),
                &[
                    "mcp",
                    NO_DEBUG,
                    KEEPER_OPTION,
                    STAND_IN,
                    NAME_OPTION,
                    "anna",
                ],
            ),
            home.root.join("anna.stderr"),
            &home.root.programs,
        );
        let group = found_in_time("group of the keeper", || {
            fs::read_to_string(home.of_the_keeper().join("group"))
                .ok()?
                .trim_end()
                .parse()
                .ok()
        });

        ask_to_end(&mut anna.child, Signal::SIGTERM);

        assert!(anna.exit_in_time().is_some_and(|exit| exit.success()));
        found_in_time("end of the keeper's group", || {
            has_no_process(Pid::from_raw(group)).then_some(())
        });
    };
    std::thread::scope(|scope| {
        for _beside in 0..BESIDE_EACH_OTHER {
            scope
                .spawn(|| (0..ENDED_AMID_CHILDREN / BESIDE_EACH_OTHER).for_each(|_| end_a_start()));
        }
    });
}

/// Beside a child of the keeper that nobody reaps once it was killed, which stands in the keeper's group for ever, as in a container whose first process reaps nobody but its own. Such a child can be made on Linux alone.
#[cfg(target_os = "linux")]
mod beside_a_child_that_nobody_reaps {
    #[cfg(feature = "relay")]
    use estafette::cli::infra::RUN_INFRASTRUCTURE_COMMAND;

    #[cfg(feature = "relay")]
    use super::super::a_host_beside_a_keeper::{BIND_ADDRESS, DOMAIN};
    use super::super::refused_or_failed::any_runs;
    use super::*;

    const PYTHON: &str = "/usr/bin/python3";
    /// Becomes the program of its arguments, to which from then on every process beneath it falls that loses its parent, and which reaps none of these: 36 is Linux's `PR_SET_CHILD_SUBREAPER`.
    const TAKES_ORPHANS_IN: &str = "import ctypes, os, sys\nassert ctypes.CDLL(None).prctl(36, 1, 0, 0, 0) == 0\nos.execv(sys.argv[1], sys.argv[1:])";
    /// Half of the 500 ms for which a group is killed again: far above what anything here takes that does not wait for them, and below what waits.
    const HALF_OF_A_GROUPS_TIME: Duration = Duration::from_millis(250);
    /// How many sessions that end their keeper are each sent a message meanwhile, the quickest answer telling whether each stands still, however loaded the machine is.
    const SENT_A_MESSAGE_MEANWHILE: usize = 3;

    impl Home {
        /// The command of estafette that takes orphans in, beside the stand-in keeper.
        fn taking_orphans_in(&self, command: &str, words: &[&str]) -> Command {
            let first = [
                "-c",
                TAKES_ORPHANS_IN,
                ESTAFETTE,
                command,
                KEEPER_OPTION,
                STAND_IN,
            ];
            self.command(Path::new(PYTHON), &[&first[..], words].concat())
        }

        /// Whether the inbox socket of the process stands in the runtime directory of this home.
        fn holds_the_socket_of(&self, process_id: u32) -> bool {
            let socket = format!("{process_id}.sock");
            fs::read_dir(&self.root)
                .unwrap()
                .filter_map(|entry| fs::read_dir(entry.unwrap().path()).ok())
                .flatten()
                .any(|file| file.unwrap().file_name() == *socket)
        }

        /// How long the session runs on once it has let its socket and its trace go, which tells the end given, with its exit, none where it runs on past every bound.
        fn waited_and_ended_once_let_go(
            &self,
            ending: &mut Session,
            told_end: ToldEnd,
        ) -> (Duration, Option<ExitStatus>) {
            let process_id = ending.child.id();
            found_in_time("whole trace without a socket", || {
                (self.holds_a_whole_trace_of(told_end) && !self.holds_the_socket_of(process_id))
                    .then_some(())
            });
            let let_go = Instant::now();
            let exit = ending.exit_in_time();
            (let_go.elapsed(), exit)
        }
    }

    /// How long a message to a session takes that is sent as the session ends its keeper, none where the two sessions met only after that.
    fn told_beside_the_end_of_a_keeper() -> Option<Duration> {
        let home = silent_at(MEMBERS, "beside");
        let mut ben = home.session_past_the_stand_in("ben");
        ben.take_a_new_card_as("ben");
        let mut anna = home.started("anna", home.taking_orphans_in("mcp", &[NO_DEBUG]));
        anna.join_as("anna");
        ben.wait_until_here("anna");
        ben.delivers_to(&mut anna, "anna");

        let children = home.processes_written_down();
        let met_before = any_runs(&children);
        home.assert_every_child_ends();
        let sent = Instant::now();
        let told = ben.call("send", &json!({"to": "anna", "message": "hello"}));
        let took = sent.elapsed();

        assert_eq!(told["delivered"], json!(true), "{told}");
        anna.ends_well_once_its_requests_end();
        met_before.then_some(took)
    }

    #[test]
    fn acknowledges_a_message_in_its_usual_time_while_it_ends_a_keeper() {
        let quickest = std::thread::scope(|scope| {
            [(); SENT_A_MESSAGE_MEANWHILE]
                .map(|()| scope.spawn(told_beside_the_end_of_a_keeper))
                .into_iter()
                .filter_map(|sent| sent.join().unwrap())
                .min()
        })
        .expect("two sessions that met before the keeper was ended");

        assert!(quickest < HALF_OF_A_GROUPS_TIME, "{quickest:?}");
    }

    #[test]
    fn lets_its_socket_and_its_trace_go_before_it_waits_for_a_keeper() {
        let by_the_signal = ToldEnd::By(Signal::SIGTERM);
        for (command, words, verb, opens_a_socket, told_end) in [
            (
                "mcp",
                &[NAME_OPTION, "anna"][..],
                "key",
                true,
                ToldEnd::ByItself,
            ),
            (
                "mcp",
                &[NAME_OPTION, "anna"],
                "network",
                true,
                ToldEnd::ByItself,
            ),
            ("doctor", &[], "network", false, by_the_signal),
            ("test-send", &["anna", "hello"], "key", false, by_the_signal),
            #[cfg(feature = "relay")]
            (
                RUN_INFRASTRUCTURE_COMMAND,
                &[BIND_ADDRESS, DOMAIN],
                "network",
                false,
                ToldEnd::ByItself,
            ),
        ] {
            let home = silent_at(verb, "goes-first");
            let mut ending = Session::start(
                &mut home.taking_orphans_in(command, words),
                home.root.join("ending.stderr"),
                &home.root.programs,
            );
            home.wait_until_the_keeper_is_silent();
            let process_id = ending.child.id();
            assert_eq!(
                home.holds_the_socket_of(process_id),
                opens_a_socket,
                "{command} {verb}"
            );

            ask_to_end(&mut ending.child, Signal::SIGTERM);
            let (waited, exit) = home.waited_and_ended_once_let_go(&mut ending, told_end);

            assert!(exit.is_some(), "{command} {verb}");
            assert!(
                waited > HALF_OF_A_GROUPS_TIME,
                "{command} {verb}: {waited:?}"
            );
        }
    }

    #[test]
    fn ends_well_once_it_has_joined_and_leaves_no_silent_keeper_behind_whom_it_waits_for_last() {
        let home = silent_at(MEMBERS, "joined-goes-first")
            .with_keeper_doing(KEEP_CARDS, &never_answering());
        let mut ben = home.session_past_the_stand_in("ben");
        ben.take_a_new_card_as("ben");
        let mut anna = home.started("anna", home.taking_orphans_in("mcp", &[]));
        anna.join_as("anna");
        anna.wait_until_here("ben");
        home.wait_until_the_keeper_is_silent();
        assert!(home.holds_the_socket_of(anna.child.id()));

        let signaled = Instant::now();
        ask_to_end(&mut anna.child, Signal::SIGTERM);
        let (waited, exit) = home.waited_and_ended_once_let_go(&mut anna, ToldEnd::ByItself);
        let took = signaled.elapsed();

        home.assert_every_child_ends();
        assert!(exit.is_some_and(|exit| exit.success()), "{exit:?}");
        assert!(took < ENDS_WITHIN, "{took:?}");
        assert!(waited > HALF_OF_A_GROUPS_TIME, "{waited:?}");
        assert_eq!(home.times_asked(KEEP_CARDS), 1);
    }
}
