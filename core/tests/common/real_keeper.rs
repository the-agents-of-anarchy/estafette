use std::path::{Path, PathBuf};

/// The keeper that cargo builds beside estafette.
pub fn real_keeper() -> PathBuf {
    let keeper = Path::new(env!("CARGO_BIN_EXE_estafette")).with_file_name("estafette-keeper");
    assert!(
        keeper.exists(),
        "{} is missing: `cargo build -p estafette-keeper` makes it",
        keeper.display()
    );
    keeper
}
