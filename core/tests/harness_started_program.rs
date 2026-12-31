#[cfg(test)]
#[path = "common/bounded_command.rs"]
mod bounded_command;
#[cfg(test)]
#[path = "common/close_standard_input.rs"]
mod close_standard_input;
#[cfg(test)]
#[path = "common/fresh_directory.rs"]
mod fresh_directory;
#[cfg(test)]
#[path = "common/over_after_what_it_started.rs"]
mod over_after_what_it_started;
#[cfg(test)]
#[path = "common/rust_sources.rs"]
mod rust_sources;
#[cfg(test)]
#[path = "common/started_program.rs"]
mod started_program;
#[cfg(test)]
#[path = "common/this_process_directory.rs"]
mod this_process_directory;

#[cfg(test)]
mod a_started_program {
    use std::collections::BTreeMap;
    use std::fs;
    use std::io;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::time::Duration;

    use super::bounded_command::sent_kill_signal;
    use super::close_standard_input::close_standard_input;
    use super::over_after_what_it_started::{
        RUNS_UNTIL_KILLED, assert_over_after_what_it_started, left_running_by,
    };
    use super::rust_sources::rust_sources_beneath;
    use super::started_program::listed_processes::{
        ListedProcess, PROCESS_STATUS_PROGRAM, listed_processes,
    };
    use super::started_program::test_home::TestHome;
    use super::started_program::{
        SEEN_WITHIN, StartedProgram, started_by, until_nothing_is_wanting,
    };
    use super::this_process_directory::fresh_directory_of_this_process_in;

    /// What a failure calls the program that a test started.
    const LABEL: &str = "the program";
    /// A bound that a program which runs on outlives at once.
    const RUNS_OUT_AT_ONCE: Duration = Duration::from_millis(1);
    const PLANTED_FAILURE: &str = "the look was refused";
    /// The number of the error by which a directory that is not there is told.
    const NO_SUCH_DIRECTORY: i32 = 2;
    /// The directories, from the repository's root, whose tests are held to the one way; those of core/trace and those beside the code are not.
    const DIRECTORIES_OF_TESTS: [&str; 3] =
        ["core/tests", "bridges/keeper/tests", "bridges/claude/tests"];
    /// What starts a program bare, in a source.
    const BARE_STARTS: [&str; 2] = [concat!(".spawn", "()"), concat!("Command::", "spawn")];
    /// Each source that may hold bare starts, how many, and why.
    const MAY_START_BARE: [(&str, usize, &str); 7] = [
        (
            "core/tests/a_session_that_asks_its_keeper/refused_or_failed.rs",
            1,
            "leads a group that its home itself must end, which is what is tested",
        ),
        (
            "core/tests/common/bounded_command.rs",
            1,
            "runs a program to its own end within a bound, for every test",
        ),
        (
            "core/tests/common/started_program.rs",
            1,
            "is the one way to start what a test ends",
        ),
        (
            "core/tests/harness_bounded_command.rs",
            5,
            "tests the wait for a bare child, or the signal by which that wait ends one, on which the one way stands",
        ),
        (
            "core/tests/lab/killable_host.rs",
            1,
            "kills a host elsewhere by a line on an open session, whose moment is timed, in no home; the session is killed where the host never stood ready",
        ),
        (
            "core/tests/lab/lab_server.rs",
            1,
            "runs a recipe on a server to its own end, in no home",
        ),
        (
            "core/tests/one_machine/scripted_node.rs",
            1,
            "starts a router in the test's own process and no program",
        ),
    ];

    /// A home of its own for the programs of one test.
    fn fresh_home() -> TestHome {
        TestHome::at(
            fresh_directory_of_this_process_in(&std::env::temp_dir(), "estafette-started-program")
                .unwrap(),
        )
    }

    /// The shell with the script, started in the home, its standard input in the test's hands.
    fn started(script: &str, home: &TestHome) -> StartedProgram {
        StartedProgram::spawned(
            Command::new("sh")
                .args(["-c", script])
                .stdin(Stdio::piped()),
            LABEL,
            &home.programs,
        )
        .unwrap()
    }

    /// A program that ends with its standard input, and the process id of the one that it had started, which runs until it is killed.
    fn program_and_what_it_started(home: &TestHome) -> (StartedProgram, u32) {
        let program = started(&format!("{RUNS_UNTIL_KILLED} & exec cat"), home);
        let left = left_running_by(program.id());
        (program, left)
    }

    #[test]
    fn harness_the_exit_of_a_program_is_over_only_once_what_it_had_started_has_ended() {
        let home = fresh_home();
        let (mut program, _left) = program_and_what_it_started(&home);

        assert_over_after_what_it_started(program.id(), || {
            close_standard_input(&mut program);
            let exit = program.exit_within(SEEN_WITHIN).unwrap();
            assert!(exit.is_some_and(|exit| exit.success()), "{exit:?}");
        });
    }

    /// Waits until the process has ended, whether or not it was reaped.
    fn wait_until_ended(process_id: u32) {
        until_nothing_is_wanting(SEEN_WITHIN, || {
            Ok(listed_processes(PROCESS_STATUS_PROGRAM)?
                .iter()
                .find(|one| one.process_id == process_id && !one.has_ended())
                .map(|one| format!("{} still ran", one.named())))
        })
        .unwrap();
    }

    #[test]
    fn harness_what_a_program_had_started_is_seen_before_the_program_is_asked_to_end() {
        let home = fresh_home();
        let (mut program, _left) = program_and_what_it_started(&home);

        assert_over_after_what_it_started(program.id(), || {
            program.asked_to_end_by(|process_id, input| {
                drop(input.take());
                wait_until_ended(process_id);
            });
            let exit = program.exit_within(SEEN_WITHIN).unwrap();
            assert!(exit.is_some_and(|exit| exit.success()), "{exit:?}");
        });
    }

    #[test]
    fn harness_a_wait_sees_first_what_a_program_had_started_that_ends_by_itself() {
        let home = fresh_home();
        let (its_input, held_by_the_test) = io::pipe().unwrap();
        let mut program = StartedProgram::spawned(
            Command::new("sh")
                .args(["-c", &format!("{RUNS_UNTIL_KILLED} & exec cat")])
                .stdin(its_input),
            LABEL,
            &home.programs,
        )
        .unwrap();

        assert_over_after_what_it_started(program.id(), || {
            let seen_then_ended = |process_id| {
                let seen = started_by(process_id);
                drop(held_by_the_test);
                wait_until_ended(process_id);
                seen
            };
            let exit = program
                .exit_within_by(seen_then_ended, SEEN_WITHIN, sent_kill_signal, SEEN_WITHIN)
                .unwrap();
            assert!(exit.is_some_and(|exit| exit.success()), "{exit:?}");
        });
    }

    #[test]
    fn harness_a_look_that_failed_before_a_program_was_asked_to_end_is_told_at_the_end() {
        let home = fresh_home();
        let mut program = started("exec cat", &home);

        program.asked_to_end_looking_by(
            |_process_id| Err(io::Error::other(PLANTED_FAILURE)),
            |_process_id, input| drop(input.take()),
        );
        let ended = program.exit_within(SEEN_WITHIN);

        assert_eq!(
            ended.unwrap_err().to_string(),
            format!("the end of {LABEL}: {PLANTED_FAILURE}")
        );
    }

    /// Ends the program and requires that this fails naming the one it had started, which is given no time to end and is killed after it.
    fn assert_the_end_names_what_runs_on(program: &mut StartedProgram, left: u32) {
        program.kill();
        let ended =
            program.exit_within_by(started_by, SEEN_WITHIN, sent_kill_signal, RUNS_OUT_AT_ONCE);

        sent_kill_signal(left).unwrap();
        assert_eq!(
            ended.unwrap_err().to_string(),
            format!(
                "the end of {LABEL}: tail (process {left}) still ran after {RUNS_OUT_AT_ONCE:?}"
            )
        );
    }

    #[test]
    fn harness_an_end_fails_naming_what_the_program_had_started_and_what_runs_on() {
        let home = fresh_home();
        let (mut program, left) = program_and_what_it_started(&home);

        assert_the_end_names_what_runs_on(&mut program, left);
    }

    #[test]
    fn harness_a_second_kill_forgets_nothing_of_what_the_first_had_left() {
        let home = fresh_home();
        let (mut program, left) = program_and_what_it_started(&home);

        program.kill();
        program.kill();

        assert_the_end_names_what_runs_on(&mut program, left);
    }

    #[test]
    fn harness_what_a_killed_program_had_started_reads_the_end_of_its_input() {
        let home = fresh_home();
        let mut program = started(
            &format!("exec 3<&0; cat <&3 & exec {RUNS_UNTIL_KILLED}"),
            &home,
        );
        let process_id = program.id();
        until_nothing_is_wanting(SEEN_WITHIN, || {
            let has_started_it = listed_processes(PROCESS_STATUS_PROGRAM)?
                .iter()
                .any(|one| one.process_id == process_id && one.command_line == RUNS_UNTIL_KILLED);
            Ok((!has_started_it).then(|| format!("`{RUNS_UNTIL_KILLED}`")))
        })
        .unwrap();

        program.end().unwrap();
    }

    #[test]
    fn harness_a_kill_whose_look_failed_is_told_at_the_end_and_the_program_is_gone() {
        let home = fresh_home();
        let mut program = started("exec cat", &home);
        let process_id = program.id();

        program.kill_looking_by(|_process_id| Err(io::Error::other(PLANTED_FAILURE)));
        let ended = program.end();

        assert_eq!(
            ended.unwrap_err().to_string(),
            format!("the end of {LABEL}: {PLANTED_FAILURE}")
        );
        let listed = listed_processes(PROCESS_STATUS_PROGRAM).unwrap();
        assert!(!listed.iter().any(|one| one.process_id == process_id));
    }

    #[test]
    fn harness_what_a_kill_saw_once_the_program_was_stopped_is_waited_for() {
        let home = fresh_home();
        let mut program = started("exec cat", &home);
        let other = started(&format!("exec {RUNS_UNTIL_KILLED}"), &home);
        let started_since_the_first_look = other.id();

        program.kill_looking_by(|_process_id| Ok(vec![started_since_the_first_look]));
        let ended =
            program.exit_within_by(started_by, SEEN_WITHIN, sent_kill_signal, RUNS_OUT_AT_ONCE);

        let failure = ended.unwrap_err().to_string();
        assert!(failure.contains("still ran"), "{failure}");
    }

    /// Whether the process is stopped, so that it can start nothing more.
    fn is_stopped(process_id: u32) -> bool {
        listed_processes(PROCESS_STATUS_PROGRAM)
            .unwrap()
            .iter()
            .find(|one| one.process_id == process_id)
            .is_some_and(ListedProcess::is_stopped)
    }

    #[test]
    fn harness_a_program_can_start_nothing_between_the_look_and_the_kill() {
        let home = fresh_home();
        let mut program = started("exec cat", &home);
        let mut stopped_at_the_look = false;

        program.kill_looking_by(|process_id| {
            stopped_at_the_look = is_stopped(process_id);
            started_by(process_id)
        });

        assert!(stopped_at_the_look);
    }

    #[test]
    fn harness_a_program_that_outlives_its_bound_can_start_nothing_before_the_signal_that_ends_it()
    {
        let home = fresh_home();
        let mut program = started("exec cat", &home);
        let mut stopped_at_the_signal = false;

        let exit = program
            .exit_within_by(
                started_by,
                RUNS_OUT_AT_ONCE,
                |process_id| {
                    stopped_at_the_signal = is_stopped(process_id);
                    sent_kill_signal(process_id)
                },
                SEEN_WITHIN,
            )
            .unwrap();

        assert_eq!(exit, None);
        assert!(stopped_at_the_signal);
    }

    #[test]
    fn harness_a_home_that_goes_tells_what_its_owner_kept_each_program_left_and_its_own_failed_removal()
     {
        let mut home = fresh_home();
        let path = home.display().to_string();
        let mut program = started("exec cat", &home);
        fs::remove_dir(&home).unwrap();
        home.keep_the_failure_of(Err(io::Error::other(PLANTED_FAILURE)));

        let gone = catch_unwind(AssertUnwindSafe(|| drop(home)));

        program.end().unwrap();
        let no_such_directory = io::Error::from_raw_os_error(NO_SUCH_DIRECTORY);
        assert_eq!(
            *gone.unwrap_err().downcast::<String>().unwrap(),
            format!(
                "{PLANTED_FAILURE}; {path}: the home goes before what was started in it has ended: {LABEL}; {path}: {no_such_directory}"
            )
        );
    }

    #[test]
    fn harness_a_home_goes_whole_and_says_nothing_once_each_of_its_programs_has_ended() {
        let home = fresh_home();
        let path = home.to_path_buf();
        fs::write(home.join("a file"), "").unwrap();
        started("exec cat", &home).end().unwrap();

        drop(home);

        assert!(!path.exists());
    }

    #[test]
    fn harness_no_test_starts_a_program_bare_but_where_it_is_listed_with_its_reason() {
        let repository = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut found = BTreeMap::new();
        for directory in DIRECTORIES_OF_TESTS {
            for source in rust_sources_beneath(&repository.join(directory)).unwrap() {
                let text = fs::read_to_string(&source).unwrap();
                let starts: usize = BARE_STARTS
                    .iter()
                    .map(|bare| text.matches(bare).count())
                    .sum();
                if starts > 0 {
                    let named = source.strip_prefix(repository).unwrap();
                    found.insert(named.display().to_string(), starts);
                }
            }
        }

        let listed: BTreeMap<String, usize> = MAY_START_BARE
            .iter()
            .map(|(source, starts, _why)| ((*source).to_owned(), *starts))
            .collect();
        let reasons = MAY_START_BARE.map(|(source, _starts, why)| format!("{source}: {why}"));
        assert_eq!(
            found,
            listed,
            "a test starts what it ends by StartedProgram::spawned, and what ends by itself by ended_within or output_within; a bare start stands only in\n{}",
            reasons.join("\n")
        );
    }
}
