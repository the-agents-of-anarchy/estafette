//! The proof that the end of a program is over only once what it had started has ended, whoever ends it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::bounded_command::sent_kill_signal;
use super::started_program::listed_processes::{PROCESS_STATUS_PROGRAM, listed_processes};
use super::started_program::until_nothing_is_wanting;

/// A program that runs until it is killed, as a line of a shell.
pub const RUNS_UNTIL_KILLED: &str = "tail -f /dev/null";
/// How long each step may take to be seen: chosen, not measured, far above any of them.
const SEEN_WITHIN: Duration = Duration::from_secs(20);

/// The process id of the program that runs until it is killed, once the process has started it.
#[track_caller]
pub fn left_running_by(process_id: u32) -> u32 {
    let mut left = None;
    until_nothing_is_wanting(SEEN_WITHIN, || {
        left = listed_processes(PROCESS_STATUS_PROGRAM)?
            .iter()
            .find(|one| one.started_by == process_id && one.command_line == RUNS_UNTIL_KILLED)
            .map(|one| one.process_id);
        Ok(left
            .is_none()
            .then(|| format!("process {process_id} had not started `{RUNS_UNTIL_KILLED}`")))
    })
    .unwrap();
    left.unwrap()
}

/// Requires that the end handed in is over only once the program that the process had started was let go and has ended, which is let go once the process itself is seen to be gone.
#[track_caller]
pub fn assert_over_after_what_it_started(process_id: u32, end: impl FnOnce()) {
    let left = left_running_by(process_id);
    let was_let_go = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let gone = until_nothing_is_wanting(SEEN_WITHIN, || {
                Ok(listed_processes(PROCESS_STATUS_PROGRAM)?
                    .iter()
                    .find(|process| process.process_id == process_id)
                    .map(|process| format!("{} was still there", process.named())))
            });
            was_let_go.store(true, Ordering::SeqCst);
            sent_kill_signal(left).unwrap();
            gone.unwrap();
        });
        end();
        assert!(
            was_let_go.load(Ordering::SeqCst),
            "the end was over while what the program had started still ran"
        );
    });
}
