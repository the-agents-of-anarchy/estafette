use estafette::event::{EventName, TraceLineName};

use super::raw_iroh_lines_trace::{FROZEN_MONOTONIC_MS, NOW_MS, RUN_BYTES};

/// The run's id as the lines spell it: `RUN_BYTES` in lowercase hex.
fn run_hex() -> String {
    RUN_BYTES
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<Vec<_>>()
        .concat()
}

/// The header of the raw line numbered `n`, through its event name.
pub fn header(n: u64, node: Option<&str>, event: &str) -> String {
    let node = node.map_or_else(String::new, |node| format!(",\"node\":\"{node}\""));
    format!(
        "{{\"v\":2,\"run\":\"{}\",\"n\":{n},\"mono_ms\":{FROZEN_MONOTONIC_MS},\"wall_ms\":{NOW_MS}{node},\"event\":\"{event}\"",
        run_hex()
    )
}

/// The raw file's first line.
pub fn raw_file_opened_line() -> String {
    format!(
        "{},\"safe_to_post\":false}}\n",
        header(0, None, TraceLineName::RawFileOpened.as_str())
    )
}
