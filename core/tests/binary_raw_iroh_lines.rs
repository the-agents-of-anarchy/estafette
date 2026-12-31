#[cfg(test)]
#[path = "common/bounded_command.rs"]
mod bounded_command;
#[cfg(test)]
#[path = "common/bounded_lines.rs"]
mod bounded_lines;
#[cfg(test)]
#[path = "support/file_growth.rs"]
mod file_growth;
#[cfg(test)]
#[path = "common/files_under_a_root.rs"]
mod files_under_a_root;
#[cfg(test)]
#[path = "common/fresh_directory.rs"]
mod fresh_directory;
#[cfg(test)]
#[path = "common/fresh_root_for_a_socket.rs"]
mod fresh_root_for_a_socket;
#[cfg(test)]
#[path = "common/killed_with_all_it_started.rs"]
mod killed_with_all_it_started;
#[cfg(test)]
#[path = "common/nobody_has_that_name.rs"]
mod nobody_has_that_name;
#[cfg(test)]
#[path = "common/real_keeper.rs"]
mod real_keeper;
#[cfg(test)]
#[path = "common/remove_scratch.rs"]
mod remove_scratch;
#[path = "common/this_process_directory.rs"]
mod this_process_directory;
#[cfg(test)]
#[path = "support/trace_files.rs"]
mod trace_files;

#[cfg(test)]
#[path = "support/whole_trace_lines.rs"]
mod whole_trace_lines;

/// iroh's own lines in the raw trace file of spec/observability.md decision 7, through the shipped binary.
#[cfg(test)]
mod raw_iroh_lines {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Stdio};

    use estafette::event::{EventName, TraceLineName};
    use serde_json::Value;

    use super::bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound};
    use super::bounded_lines::first_lines_within;
    use super::files_under_a_root::{DATA_HOME, beside_the_keeper, binary, create_network};
    use super::fresh_root_for_a_socket::fresh_root_for_a_socket;
    use super::killed_with_all_it_started::LeftByAKill;
    use super::nobody_has_that_name::nobody_has_that_name;
    use super::remove_scratch::remove_scratch;
    use super::trace_files::{announcement_of_one_run, trace_files_of_one_run};
    use super::whole_trace_lines::{wait_for_whole_lines, whole_lines_of_a_run_file};
    use estafette_trace_reader::TraceLine;

    const SCRATCH_PREFIX: &str = "eri";
    const NETWORK: &str = "lab";
    const UNKNOWN_HANDLE: &str = "bob";
    const BODY: &str = "hello";
    const A_WHOLE_LINE_OF_IROH: &str = "whole line of iroh";
    const SPEC_IROH_EVENTS_TARGET: &str = "iroh::_events";
    const SPEC_IROH_TARGETS: [&str; 4] = [
        SPEC_IROH_EVENTS_TARGET,
        "iroh::socket::remote_map",
        "iroh_gossip::proto::hyparview",
        "iroh_gossip::net",
    ];
    const TARGET_SEPARATOR: &str = "::";

    /// A scratch root for an inbox socket, with a network created in it.
    fn machine_with_network(test_tag: &str) -> PathBuf {
        let root = fresh_root_for_a_socket(&format!("{SCRATCH_PREFIX}-{test_tag}")).unwrap();
        create_network(&root, NETWORK);
        root
    }

    /// A child process killed when this value drops and waited for with every program that it had started, whether the test passed or failed.
    struct KilledOnDrop(Child);

    impl Drop for KilledOnDrop {
        fn drop(&mut self) {
            let mut left = LeftByAKill::default();
            let killed = left.kill(&mut self.0);
            drop(self.0.wait());
            let ended = killed.and_then(|()| left.ended_in_time());
            assert!(ended.is_ok() || std::thread::panicking(), "{ended:?}");
        }
    }

    /// Each line of a trace file as JSON.
    fn lines_of(path: &Path) -> Vec<Value> {
        fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    /// Whether the target is the spec target itself or a target beneath it, never a sibling that merely shares its first characters.
    fn falls_under(target: &str, spec_target: &str) -> bool {
        target == spec_target
            || target
                .strip_prefix(spec_target)
                .is_some_and(|beneath| beneath.starts_with(TARGET_SEPARATOR))
    }

    #[test]
    fn observability_decision_7_a_process_that_starts_an_endpoint_writes_iroh_lines_of_the_four_targets_after_the_raw_file_first_line_and_nothing_more_to_standard_error()
     {
        let root = machine_with_network("installed");

        let sent = binary(&root)
            .args(beside_the_keeper("test-send", &[UNKNOWN_HANDLE, BODY]))
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();

        assert_eq!(sent.status.code(), Some(1), "{sent:?}");
        assert_eq!(sent.stdout, Vec::<u8>::new());
        assert_eq!(
            String::from_utf8(sent.stderr).unwrap(),
            format!(
                "{}{}",
                announcement_of_one_run(&root.join(DATA_HOME)),
                nobody_has_that_name()
            )
        );
        let (_events, raw) = trace_files_of_one_run(&root.join(DATA_HOME));
        let lines = lines_of(&raw);
        let (first, iroh_lines) = lines.split_first().unwrap();
        assert_eq!(first["event"], TraceLineName::RawFileOpened.as_str());
        let targets: Vec<&str> = iroh_lines
            .iter()
            .map(|line| line["target"].as_str().unwrap_or_default())
            .collect();
        assert!(
            targets
                .iter()
                .any(|target| falls_under(target, SPEC_IROH_EVENTS_TARGET)),
            "no line of {SPEC_IROH_EVENTS_TARGET} among {targets:?}"
        );
        for target in &targets {
            assert!(
                SPEC_IROH_TARGETS
                    .iter()
                    .any(|spec_target| falls_under(target, spec_target)),
                "{target} is none of the four targets"
            );
        }
        remove_scratch(&root).unwrap();
    }

    /// Whether the whole lines hold at least one line of iroh.
    fn hold_a_line_of_iroh(lines: &[TraceLine]) -> bool {
        lines
            .iter()
            .any(|line| line.event == TraceLineName::IrohLine.as_str())
    }

    #[test]
    fn observability_decision_7_a_process_killed_after_it_bound_an_endpoint_and_wrote_lines_of_iroh_leaves_in_its_raw_file_only_whole_numbered_lines_its_own_unended_line_and_zero_bytes()
     {
        let root = machine_with_network("killed");
        let mut child = KilledOnDrop(
            binary(&root)
                .args(beside_the_keeper("tail", &[]))
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        first_lines_within(child.0.stderr.take().unwrap(), 1, COMMAND_ENDS_WITHIN).unwrap();
        let (_events, raw) = trace_files_of_one_run(&root.join(DATA_HOME));
        let waited_for_a_line_of_iroh =
            wait_for_whole_lines(&raw, A_WHOLE_LINE_OF_IROH, hold_a_line_of_iroh);

        assert!(
            child.0.try_wait().unwrap().is_none(),
            "{}: tail ended by itself before the kill",
            raw.display()
        );
        drop(child);

        if let Err(timeline) = waited_for_a_line_of_iroh {
            panic!("{timeline}");
        }
        let lines = whole_lines_of_a_run_file(&raw);
        let numbers: Vec<u64> = lines.iter().map(|line| line.n).collect();
        let consecutive: Vec<u64> = (0..).take(numbers.len()).collect();
        assert_eq!(numbers, consecutive, "{}", raw.display());
        assert!(hold_a_line_of_iroh(&lines), "{}", raw.display());
        remove_scratch(&root).unwrap();
    }
}
