/// A run's id as the file names and lines spell it: its bytes in lowercase hex.
pub fn run_hex(run_bytes: &[u8]) -> String {
    run_bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<Vec<_>>()
        .concat()
}
