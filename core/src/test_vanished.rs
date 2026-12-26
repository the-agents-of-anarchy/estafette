//! What a test holds of a process it has killed: a runtime no longer driven, and what ran on it.

/// What ran on a runtime that is no longer driven, gone the way a killed process is: its connections fall silent and none is closed.
pub struct Vanished<Held> {
    pub runtime: tokio::runtime::Runtime,
    pub held: Held,
}

impl<Held: Send + 'static> Vanished<Held> {
    /// Drops what is held inside its runtime, then the runtime, off the test's own runtime.
    pub async fn forget(self) {
        tokio::task::spawn_blocking(move || {
            let Self { runtime, held } = self;
            runtime.block_on(async move { drop(held) });
            drop(runtime);
        })
        .await
        .unwrap();
    }
}
