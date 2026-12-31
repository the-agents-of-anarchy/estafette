#[path = "common/bounded_command.rs"]
mod bounded_command;
#[path = "common/killed_with_all_it_started.rs"]
mod killed_with_all_it_started;

#[cfg(test)]
mod what_a_killed_program_had_started {
    use std::io::{self, BufRead, BufReader, PipeWriter};
    use std::process::{Child, Command, Stdio};
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::time::Duration;

    use super::killed_with_all_it_started::LeftByAKill;

    /// A script that starts a program which reads until nobody can write to it any more, says so, and runs on until it is killed.
    const LEAVES_A_READER: &str =
        "exec 3<&0; cat <&3 > /dev/null & echo started; exec tail -f /dev/null";
    /// How long the end is watched not to be over while a program is left: chosen, not measured, far above the end of one that waits for none.
    const NOT_OVER_FOR: Duration = Duration::from_secs(2);
    /// How long the end may take once nothing is left: chosen, not measured, far above a listing of the processes.
    const OVER_WITHIN: Duration = Duration::from_secs(20);
    /// A bound that a program which goes on runs out of at once.
    const RUNS_OUT_AT_ONCE: Duration = Duration::from_millis(1);

    /// A program that has started a reader, with the one end by which the reader is kept running.
    fn program_with_a_reader() -> (Child, PipeWriter) {
        let (its_input, keeps_the_reader) = io::pipe().unwrap();
        let mut program = Command::new("sh")
            .args(["-c", LEAVES_A_READER])
            .stdin(its_input)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut said = String::new();
        BufReader::new(program.stdout.take().unwrap())
            .read_line(&mut said)
            .unwrap();
        assert_eq!(said, "started\n");
        (program, keeps_the_reader)
    }

    #[test]
    fn harness_the_wait_for_what_a_killed_program_had_started_is_over_once_that_has_ended() {
        let (mut program, keeps_the_reader) = program_with_a_reader();
        let mut left = LeftByAKill::default();
        let (ended, end_seen) = mpsc::channel();

        left.kill(&mut program).unwrap();
        let exit = program.wait().unwrap();
        std::thread::spawn(move || {
            drop(ended.send(left.ended_in_time().map_err(|failure| failure.to_string())));
        });

        assert!(!exit.success(), "{exit}");
        assert_eq!(
            end_seen.recv_timeout(NOT_OVER_FOR),
            Err(RecvTimeoutError::Timeout)
        );
        drop(keeps_the_reader);
        assert_eq!(end_seen.recv_timeout(OVER_WITHIN), Ok(Ok(())));
    }

    #[test]
    fn harness_a_wait_that_runs_out_names_the_programs_that_a_killed_one_had_started() {
        let (mut program, keeps_the_reader) = program_with_a_reader();
        let mut left = LeftByAKill::default();

        left.kill(&mut program).unwrap();
        program.wait().unwrap();
        let failure = left.ended_within(RUNS_OUT_AT_ONCE).unwrap_err().to_string();

        assert!(
            failure.starts_with("no end of what a killed program had started, processes ["),
            "{failure}"
        );
        drop(keeps_the_reader);
        left.ended_in_time().unwrap();
    }

    #[test]
    fn harness_a_second_kill_forgets_nothing_of_what_the_first_had_left() {
        let (mut program, keeps_the_reader) = program_with_a_reader();
        let mut left = LeftByAKill::default();

        left.kill(&mut program).unwrap();
        program.wait().unwrap();
        left.kill(&mut program).unwrap();

        assert!(left.ended_within(RUNS_OUT_AT_ONCE).is_err());
        drop(keeps_the_reader);
        left.ended_in_time().unwrap();
    }
}
