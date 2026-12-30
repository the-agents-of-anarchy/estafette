//! The turn that the spawn of a child and the release of a lock take in the tests of one process.

/// Held by a test for the whole life of a child it spawns and by a test from its first claim to its last check that a released lock is free, since a child holds a copy of every open descriptor, and so of every lock, until it execs.
pub static CHILD_SPAWNS_APART_FROM_LOCK_RELEASES: tokio::sync::Mutex<()> =
    tokio::sync::Mutex::const_new(());

/// Waits until no child spawn and no lock release of another test is under way, and keeps both away until the guard drops, for a test that runs no async code while it holds the guard and panics when called inside a runtime.
pub fn kept_apart_from_child_spawns() -> tokio::sync::MutexGuard<'static, ()> {
    CHILD_SPAWNS_APART_FROM_LOCK_RELEASES.blocking_lock()
}
