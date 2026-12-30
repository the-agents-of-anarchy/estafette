//! The wait for a watched value to move on, whoever may not see the value itself.

use std::future::Future;

use tokio::sync::watch;

/// Ends at the next change of the value after this call, one before the first poll among them.
pub fn next_change_of<Watched: Send + Sync>(
    value: &watch::Sender<Watched>,
) -> impl Future<Output = ()> + Send + use<Watched> {
    let mut changes = value.subscribe();
    async move { drop(changes.changed().await) }
}
