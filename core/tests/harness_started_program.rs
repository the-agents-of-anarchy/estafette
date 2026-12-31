#[cfg(test)]
#[path = "common/bounded_command.rs"]
mod bounded_command;
#[cfg(test)]
#[path = "common/close_standard_input.rs"]
mod close_standard_input;
#[cfg(test)]
#[path = "common/over_after_what_it_started.rs"]
mod over_after_what_it_started;
#[cfg(test)]
#[path = "common/started_program.rs"]
mod started_program;

#[cfg(test)]
mod a_started_program {
    use std::io;
    use std::process::{Command, Stdio};
    use std::time::Duration;

    use super::bounded_command::sent_kill_signal;
    use super::close_standard_input::close_standard_input;
    use super::over_after_what_it_started::{
        RUNS_UNTIL_KILLED, assert_over_after_what_it_started, left_running_by,
    };
    use super::started_program::listed_processes::{
        ListedProcess, PROCESS_STATUS_PROGRAM, listed_processes,
    };
    use super::started_program::programs_of_a_home::ProgramsOfAHome;
    use super::started_program::{StartedProgram, started_by, until_nothing_is_wanting};

    /// What a failure calls the program that a test started.
    const LABEL: &str = "the program";
    /// A bound that a program which runs on outlives at once.
    const RUNS_OUT_AT_ONCE: Duration = Duration::from_millis(1);
    /// How long the program may take to be seen or to end by itself: chosen, not measured, far above each.
    const SEEN_WITHIN: Duration = Duration::from_secs(20);
    const PLANTED_FAILURE: &str = "the look was refused";

    /// The shell with the script, started in the home, its standard input in the test's hands.
    fn started(script: &str, home: &ProgramsOfAHome) -> StartedProgram {
        StartedProgram::spawned(
            Command::new("sh")
                .args(["-c", script])
                .stdin(Stdio::piped()),
            LABEL,
            home,
        )
        .unwrap()
    }

    /// A program that ends with its standard input, and the process id of the one that it had started, which runs until it is killed.
    fn program_and_what_it_started(home: &ProgramsOfAHome) -> (StartedProgram, u32) {
        let program = started(&format!("{RUNS_UNTIL_KILLED} & exec cat"), home);
        let left = left_running_by(program.id());
        (program, left)
    }

    #[test]
    fn harness_the_exit_of_a_program_is_over_only_once_what_it_had_started_has_ended() {
        let (mut program, _left) = program_and_what_it_started(&ProgramsOfAHome::default());

        assert_over_after_what_it_started(program.id(), || {
            close_standard_input(&mut program);
            let exit = program.exit_within(SEEN_WITHIN).unwrap();
            assert!(exit.is_some_and(|exit| exit.success()), "{exit:?}");
        });
    }

    /// Ends the program and requires that this fails naming the one it had started, which is given no time to end and is killed after it.
    fn assert_the_end_names_what_runs_on(program: &mut StartedProgram, left: u32) {
        let ended = program.end_giving_what_it_started(RUNS_OUT_AT_ONCE);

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
        let (mut program, left) = program_and_what_it_started(&ProgramsOfAHome::default());

        assert_the_end_names_what_runs_on(&mut program, left);
    }

    #[test]
    fn harness_a_second_kill_forgets_nothing_of_what_the_first_had_left() {
        let (mut program, left) = program_and_what_it_started(&ProgramsOfAHome::default());

        program.kill();
        program.kill();

        assert_the_end_names_what_runs_on(&mut program, left);
    }

    #[test]
    fn harness_what_a_killed_program_had_started_reads_the_end_of_its_input() {
        let mut program = started(
            &format!("exec 3<&0; cat <&3 & exec {RUNS_UNTIL_KILLED}"),
            &ProgramsOfAHome::default(),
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
        let mut program = started("exec cat", &ProgramsOfAHome::default());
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
        let mut program = started("exec cat", &ProgramsOfAHome::default());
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
        let mut program = started("exec cat", &ProgramsOfAHome::default());
        let mut stopped_at_the_signal = false;

        let exit = program
            .exit_within_ending_by(RUNS_OUT_AT_ONCE, |process_id| {
                stopped_at_the_signal = is_stopped(process_id);
                sent_kill_signal(process_id)
            })
            .unwrap();

        assert_eq!(exit, None);
        assert!(stopped_at_the_signal);
    }

    #[test]
    fn harness_a_home_names_a_program_until_its_end_and_no_longer() {
        let home = ProgramsOfAHome::default();
        let mut program = started("exec cat", &home);

        let before = home.none_left();
        program.end().unwrap();

        assert_eq!(
            before.unwrap_err().to_string(),
            format!("the home goes before what was started in it has ended: {LABEL}")
        );
        home.none_left().unwrap();
    }
}
