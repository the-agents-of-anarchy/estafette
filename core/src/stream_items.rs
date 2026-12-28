//! The one module that names the stream crate: the `Stream` trait, `BoxStream`, `StreamExt::next`, `FuturesUnordered` and `join_all`.

pub use n0_future::boxed::BoxStream;
pub use n0_future::{FuturesUnordered, Stream, StreamExt, join_all};
