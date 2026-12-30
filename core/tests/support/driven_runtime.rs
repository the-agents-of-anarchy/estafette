use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use tokio::runtime::Handle;
use tokio::sync::oneshot;

/// How long the runtime may take to start and to be gone: chosen, not measured, far above either.
const STARTS_OR_STOPS_WITHIN: Duration = Duration::from_secs(20);

/// A current-thread runtime driven on a thread of its own until dropped, so the test thread may block on it while its tasks run.
pub struct DrivenRuntime {
    handle: Handle,
    stop_driver: Option<oneshot::Sender<()>>,
    driver: Option<JoinHandle<()>>,
}

impl DrivenRuntime {
    /// Starts the runtime on a thread of its own and returns once its handle is ready.
    pub fn start() -> Self {
        let (handle_sender, handle_receiver) = std::sync::mpsc::channel();
        let (stop_driver, stopped) = oneshot::channel::<()>();
        let driver = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            handle_sender.send(runtime.handle().clone()).unwrap();
            runtime.block_on(async {
                drop(stopped.await);
            });
        });
        Self {
            handle: handle_receiver
                .recv_timeout(STARTS_OR_STOPS_WITHIN)
                .unwrap(),
            stop_driver: Some(stop_driver),
            driver: Some(driver),
        }
    }

    /// The handle the test thread blocks on and spawns the runtime's tasks with.
    pub const fn handle(&self) -> &Handle {
        &self.handle
    }

    /// Stops driving the runtime and waits within a bound until it is gone with every task it ran, a no-op once stopped.
    pub fn stop(&mut self) {
        drop(self.stop_driver.take());
        if let Some(driver) = self.driver.take() {
            let asked_first = Instant::now();
            while !driver.is_finished() && asked_first.elapsed() < STARTS_OR_STOPS_WITHIN {
                std::thread::yield_now();
            }
            assert!(
                driver.is_finished() || std::thread::panicking(),
                "the runtime was not gone within {STARTS_OR_STOPS_WITHIN:?}"
            );
        }
    }
}

impl Drop for DrivenRuntime {
    fn drop(&mut self) {
        self.stop();
    }
}
