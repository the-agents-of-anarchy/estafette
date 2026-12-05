#[cfg(test)]
#[path = "common/remove_scratch.rs"]
mod remove_scratch;

#[cfg(test)]
#[path = "support/raw_iroh_lines_trace.rs"]
mod raw_iroh_lines_trace;

/// `spec/observability.md` decision 7 through the install the composition root calls, in a process of its own.
#[cfg(test)]
mod raw_iroh_lines_install {
    use std::fs;
    use std::sync::Arc;

    use estafette::event::{EventName, TraceLineName};
    use estafette::trace::iroh_lines::install;
    use estafette::trace::{TraceBounds, TraceEffects, TraceStop};

    use super::raw_iroh_lines_trace::{frozen_clocks, scratch_trace_directory, started};
    use super::remove_scratch::remove_scratch;
    use serde_json::Value;

    const SPEC_REFUSAL_START: &str = "cannot write iroh's own lines into the raw trace file: ";
    const SPEC_REFUSAL_END: &str = "; run with --no-debug to write no trace";
    const MARKER_TARGET: &str = "iroh::_events::direct_addrs";
    const MARKER_ADDRS: &str = "a marker";

    #[test]
    fn observability_decision_7_install_sends_iroh_lines_to_the_raw_file_once_per_process_and_refuses_a_second_install_naming_no_debug()
     {
        let (root, directory) = scratch_trace_directory("install");
        let trace = started(
            &directory,
            &TraceEffects::of_the_operating_system(frozen_clocks()),
            TraceBounds::SPEC,
        );

        install(Arc::clone(&trace)).unwrap();
        tracing::debug!(target: MARKER_TARGET, addrs = MARKER_ADDRS);
        let refused = install(Arc::clone(&trace)).unwrap_err();

        let refusal = refused.to_string();
        assert!(refusal.starts_with(SPEC_REFUSAL_START), "{refusal}");
        assert!(refusal.ends_with(SPEC_REFUSAL_END), "{refusal}");
        assert!(matches!(
            trace.finish(),
            [TraceStop::Drained, TraceStop::Drained]
        ));
        let raw = fs::read_to_string(&trace.files().raw).unwrap();
        let lines: Vec<Value> = raw
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let [_first_line, iroh_line] = lines.as_slice() else {
            panic!("the raw file holds its first line and one iroh line: {raw}");
        };
        assert_eq!(iroh_line["event"], TraceLineName::IrohLine.as_str());
        assert_eq!(iroh_line["target"], MARKER_TARGET);
        assert_eq!(iroh_line["fields"]["addrs"], MARKER_ADDRS);
        remove_scratch(&root).unwrap();
    }
}
