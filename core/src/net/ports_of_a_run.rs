//! The UDP ports the cards of one run of these tests derive, kept where every other run on this machine reads them, so no two runs beside each other give a card the same port.

use std::collections::BTreeSet;
use std::fs::{self, File, TryLockError};
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

/// The file a run holds while it reads what the others were given and takes ports itself.
const TURN: &str = "turn";

/// The ports given to the cards of this process.
static OF_THIS_PROCESS: LazyLock<Mutex<PortsOfARun>> = LazyLock::new(|| {
    Mutex::new(PortsOfARun::begun_in(
        &directory_of_this_user(),
        &std::process::id().to_string(),
    ))
});

/// Gives the ports to this process, unless a card of this or another run has one of them or they are refused while no other run takes any; whether they were given.
pub fn given_to_this_process(ports: &BTreeSet<u16>, are_free: impl FnOnce() -> bool) -> bool {
    OF_THIS_PROCESS.lock().unwrap().give(ports, are_free)
}

/// Where the runs of the user who built this test program keep their ports, apart from another user's, whose files this one may not open.
fn directory_of_this_user() -> PathBuf {
    let builder = fs::metadata(std::env::current_exe().unwrap())
        .unwrap()
        .uid();
    std::env::temp_dir().join(format!("estafette-test-card-ports-{builder}"))
}

/// The ports one run was given, in a file it holds locked for as long as it lasts, which the operating system lets go however the run ends.
struct PortsOfARun {
    directory: PathBuf,
    name: String,
    record: File,
    given: BTreeSet<u16>,
}

impl PortsOfARun {
    /// The run of the name, given no port yet.
    fn begun_in(directory: &Path, name: &str) -> Self {
        fs::create_dir_all(directory).unwrap();
        let _turn = turn_in(directory);
        let record = File::create(directory.join(name)).unwrap();
        record.try_lock().unwrap();
        Self {
            directory: directory.to_owned(),
            name: name.to_owned(),
            record,
            given: BTreeSet::new(),
        }
    }

    /// Gives the ports to the run, unless a run that lasts has one of them or they are refused; whether they were given.
    fn give(&mut self, ports: &BTreeSet<u16>, are_free: impl FnOnce() -> bool) -> bool {
        let _turn = turn_in(&self.directory);
        let is_given = ports.is_disjoint(&self.given)
            && ports.is_disjoint(&self.given_to_the_others())
            && are_free();
        if is_given {
            for port in ports {
                writeln!(self.record, "{port}").unwrap();
            }
            self.given.extend(ports);
        }
        is_given
    }

    /// The ports of every other run that lasts, removing the file of each that ended.
    fn given_to_the_others(&self) -> BTreeSet<u16> {
        let mut given = BTreeSet::new();
        for entry in fs::read_dir(&self.directory).unwrap() {
            let entry = entry.unwrap();
            if entry.file_name() == TURN || entry.file_name() == self.name.as_str() {
                continue;
            }
            match File::open(entry.path()).unwrap().try_lock() {
                Ok(()) => fs::remove_file(entry.path()).unwrap(),
                Err(TryLockError::WouldBlock) => given.extend(
                    fs::read_to_string(entry.path())
                        .unwrap()
                        .lines()
                        .map(|port| port.parse::<u16>().unwrap()),
                ),
                Err(TryLockError::Error(failure)) => {
                    panic!("{}: {failure}", entry.path().display())
                }
            }
        }
        given
    }
}

/// The turn of one run to read and take ports, over when what is returned is dropped.
fn turn_in(directory: &Path) -> File {
    let turn = File::create(directory.join(TURN)).unwrap();
    turn.lock().unwrap();
    turn
}

mod tests {
    use std::sync::Barrier;
    use std::thread;

    use super::*;
    use crate::scratch_removal::remove_when_the_test_ends;
    use crate::test_waits::kept_apart_from_child_spawns;
    use crate::this_process_directory::fresh_directory_of_this_process_in;

    #[test]
    fn a_port_of_one_run_is_given_to_no_other_until_that_run_ends() {
        let _apart_from_child_spawns = kept_apart_from_child_spawns();
        let directory =
            fresh_directory_of_this_process_in(&std::env::temp_dir(), "ports-of-a-run").unwrap();
        let mut first = PortsOfARun::begun_in(&directory, "first");
        let mut second = PortsOfARun::begun_in(&directory, "second");
        let (of_the_first, sharing_one, apart) = (
            BTreeSet::from([30_001, 30_002, 30_003]),
            BTreeSet::from([30_003, 30_004, 30_005]),
            BTreeSet::from([30_006, 30_007, 30_008]),
        );

        assert!(first.give(&of_the_first, || true));
        assert!(!second.give(&sharing_one, || true));
        assert!(second.give(&apart, || true));
        assert!(!first.give(&apart, || true));
        assert!(!first.give(&of_the_first, || true));
        drop(first);
        assert!(!second.give(&sharing_one, || false));
        assert!(second.give(&sharing_one, || true));

        remove_when_the_test_ends(&directory);
    }

    #[test]
    fn of_the_runs_that_ask_for_the_same_ports_at_once_one_alone_is_given_them() {
        let directory =
            fresh_directory_of_this_process_in(&std::env::temp_dir(), "ports-of-a-run").unwrap();
        let mut runs = ["first", "second", "third", "fourth"]
            .map(|name| PortsOfARun::begun_in(&directory, name));
        let ports = BTreeSet::from([30_001, 30_002, 30_003]);
        let turn_is_taken = || {
            let turn = File::open(directory.join(TURN)).unwrap();
            matches!(turn.try_lock(), Err(TryLockError::WouldBlock))
        };
        let at_once = Barrier::new(runs.len());

        let given = thread::scope(|scope| {
            runs.each_mut()
                .map(|run| {
                    scope.spawn(|| {
                        at_once.wait();
                        run.give(&ports, || {
                            assert!(turn_is_taken(), "another run can read and take ports now");
                            true
                        })
                    })
                })
                .map(|asking| asking.join().unwrap())
        });

        assert_eq!(given.into_iter().filter(|is_given| *is_given).count(), 1);
        remove_when_the_test_ends(&directory);
    }
}
