use crate::frozen_run::RUN_BYTES;

/// The run's id as the file names and lines spell it: `RUN_BYTES` in lowercase hex.
pub fn run_hex() -> String {
    RUN_BYTES
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<Vec<_>>()
        .concat()
}
