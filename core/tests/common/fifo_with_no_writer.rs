//! A FIFO that nobody writes to, and work on it that is bounded.

use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

/// The longest a test waits for work that a FIFO with no writer would stop.
pub const FIFO_WORK_ENDS_WITHIN: Duration = Duration::from_secs(30);

/// A FIFO nobody has opened for writing, in a scratch directory of its own that goes when the value drops.
pub struct FifoWithNoWriter {
    root: std::path::PathBuf,
}

impl FifoWithNoWriter {
    /// A fresh FIFO, made by the `mkfifo` command.
    pub fn made(tag: &str) -> Self {
        let root = crate::this_process_directory::fresh_directory_of_this_process_in(
            &std::env::temp_dir(),
            &format!("fifo-{tag}"),
        )
        .unwrap();
        let _apart_from_lock_releases = crate::child_spawns::kept_apart_from_child_spawns();
        let made = std::process::Command::new(MAKE_FIFO_COMMAND)
            .arg(root.join(FIFO_NAME))
            .status()
            .unwrap();
        assert!(made.success(), "{MAKE_FIFO_COMMAND} exited with {made}");
        Self { root }
    }

    /// Where the FIFO stands.
    pub fn path(&self) -> std::path::PathBuf {
        self.root.join(FIFO_NAME)
    }

    fn open_for_writing_to_free_a_reader_blocked_on_it(&self) {
        drop(
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(self.path()),
        );
    }
}

impl Drop for FifoWithNoWriter {
    fn drop(&mut self) {
        crate::scratch_removal::remove_when_the_test_ends(&self.root);
    }
}

const FIFO_NAME: &str = "blocked";
const MAKE_FIFO_COMMAND: &str = "mkfifo";

/// What the work ends with, run on a thread of its own under a runtime of its own, or the test failing by the name of what it awaited once the bound runs out, after the FIFO is opened for writing so that a thread blocked reading it ends too, or by the name of a worker that panicked.
pub fn ended_on_a_thread_within<Output: Send + 'static>(
    awaited: &str,
    within: Duration,
    fifo: &FifoWithNoWriter,
    work: impl AsyncFnOnce() -> Output + Send + 'static,
) -> Output {
    ended_on_a_thread_within_once_begun(awaited, within, fifo, async move |bound| {
        bound.begins();
        work().await
    })
}

/// The signal a worker gives when its bound is to start, once it holds what it first queued for.
pub struct BoundStart(std::sync::mpsc::Sender<()>);

impl BoundStart {
    /// Starts the bound of the worker's wait.
    pub fn begins(self) {
        self.0.send(()).unwrap_or_default();
    }
}

/// As `ended_on_a_thread_within`, with the bound starting when the work calls `begins` on the signal it is given, not when the thread is spawned; a worker that panics or ends before it begins is judged at once.
pub fn ended_on_a_thread_within_once_begun<Output: Send + 'static>(
    awaited: &str,
    within: Duration,
    fifo: &FifoWithNoWriter,
    work: impl AsyncFnOnce(BoundStart) -> Output + Send + 'static,
) -> Output {
    let (begun, bound_started) = std::sync::mpsc::channel();
    let (ended, outcome) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        ended
            .send(runtime.block_on(work(BoundStart(begun))))
            .unwrap_or_default();
    });
    bound_started.recv().unwrap_or_default();
    match outcome.recv_timeout(within) {
        Ok(output) => output,
        Err(RecvTimeoutError::Timeout) => {
            fifo.open_for_writing_to_free_a_reader_blocked_on_it();
            panic!("no {awaited} within {within:?}")
        }
        Err(RecvTimeoutError::Disconnected) => {
            panic!("the worker of {awaited} panicked before it ended")
        }
    }
}
