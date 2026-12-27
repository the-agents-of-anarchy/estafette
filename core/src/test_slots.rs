//! How many tests of one kind may run at once in this process, which follows the processors of the machine.

use std::num::NonZeroUsize;

use tokio::sync::Semaphore;

/// The processors of the machine GitHub gives this public repository's runs.
const PROCESSORS_OF_GITHUBS_RUNNER: usize = 4;

/// The slots of one kind of test on a machine of so many processors: as many as on GitHub's runner, and one more for each processor past that runner's.
fn slots_on(processors: NonZeroUsize, on_githubs_runner: NonZeroUsize) -> Semaphore {
    let past_githubs_runner = processors
        .get()
        .saturating_sub(PROCESSORS_OF_GITHUBS_RUNNER);
    Semaphore::new(on_githubs_runner.saturating_add(past_githubs_runner).get())
}

/// The slots of one kind of test on the machine these tests run on.
pub fn slots_of_this_machine(on_githubs_runner: NonZeroUsize) -> Semaphore {
    slots_on(
        std::thread::available_parallelism().unwrap(),
        on_githubs_runner,
    )
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;

    use super::{slots_of_this_machine, slots_on};

    const PROCESSORS_GITHUB_GIVES: usize = 4;
    const MOST_AT_ONCE_ON_GITHUBS_RUNNER: usize = 8;
    const MOST_PROCESSORS_PAST_GITHUBS_RUNNER: usize = 128;

    fn count(of: usize) -> NonZeroUsize {
        NonZeroUsize::new(of).unwrap()
    }

    #[test]
    fn a_machine_of_no_more_processors_than_githubs_runs_as_many_at_once_as_githubs_does() {
        for processors in 1..=PROCESSORS_GITHUB_GIVES {
            for on_githubs_runner in 1..=MOST_AT_ONCE_ON_GITHUBS_RUNNER {
                let slots = slots_on(count(processors), count(on_githubs_runner));

                assert_eq!(slots.available_permits(), on_githubs_runner, "{processors}");
            }
        }
    }

    #[test]
    fn a_larger_machine_runs_one_more_at_once_for_each_processor_past_githubs() {
        for past_githubs_runner in 1..=MOST_PROCESSORS_PAST_GITHUBS_RUNNER {
            for on_githubs_runner in 1..=MOST_AT_ONCE_ON_GITHUBS_RUNNER {
                let processors = count(PROCESSORS_GITHUB_GIVES + past_githubs_runner);

                let slots = slots_on(processors, count(on_githubs_runner));

                assert_eq!(
                    slots.available_permits(),
                    on_githubs_runner + past_githubs_runner,
                    "{past_githubs_runner}"
                );
            }
        }
    }

    #[test]
    fn this_machine_runs_one_more_at_once_for_each_of_its_processors_past_githubs() {
        let processors = std::thread::available_parallelism().unwrap().get();
        let past_githubs_runner = processors.saturating_sub(PROCESSORS_GITHUB_GIVES);
        for on_githubs_runner in 1..=MOST_AT_ONCE_ON_GITHUBS_RUNNER {
            let slots = slots_of_this_machine(count(on_githubs_runner));

            assert_eq!(
                slots.available_permits(),
                on_githubs_runner + past_githubs_runner,
                "{processors}"
            );
        }
    }
}
