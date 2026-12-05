use std::fs;
use std::path::{Path, PathBuf};

/// Where the trace files of every run lie under a data home (spec/observability.md decision 4).
const TRACES_UNDER_DATA_HOME: &str = "estafette/traces";
/// The end of an events file's name.
pub const EVENTS_SUFFIX: &str = ".events.jsonl";
/// The end of a raw file's name.
pub const RAW_SUFFIX: &str = ".raw.jsonl";

/// The trace directory under the data home.
pub fn traces_directory(data_home: &Path) -> PathBuf {
    data_home.join(TRACES_UNDER_DATA_HOME)
}

/// The events file and the raw file of the one run in the data home's trace directory.
pub fn trace_files_of_one_run(data_home: &Path) -> (PathBuf, PathBuf) {
    let traces = traces_directory(data_home);
    let mut names: Vec<String> = fs::read_dir(&traces)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    let [events, raw] = names.as_slice() else {
        panic!("one run's two files under {}: {names:?}", traces.display());
    };
    assert!(events.ends_with(EVENTS_SUFFIX), "{names:?}");
    assert!(raw.ends_with(RAW_SUFFIX), "{names:?}");
    assert_eq!(
        events.strip_suffix(EVENTS_SUFFIX),
        raw.strip_suffix(RAW_SUFFIX),
        "{names:?}"
    );
    (traces.join(events), traces.join(raw))
}

/// The first line the binary writes to standard error under `--debug` (spec/observability.md decision 3).
pub fn announcement_of(events: &Path, raw: &Path) -> String {
    format!(
        "writing the debug trace: {} (safe to post) and {} (not safe to post)\n",
        events.display(),
        raw.display()
    )
}

/// The first line of the one run in the data home.
pub fn announcement_of_one_run(data_home: &Path) -> String {
    let (events, raw) = trace_files_of_one_run(data_home);
    announcement_of(&events, &raw)
}

#[cfg(test)]
mod tests {
    use std::panic::catch_unwind;

    use super::*;
    use crate::remove_scratch::remove_scratch;
    use crate::this_process_directory::fresh_directory_of_this_process_in;

    /// The name of the events file of the run a test lays out.
    const EVENTS_FILE: &str = "20261112T225914Z-6c935f82c118f7b3-estafette.events.jsonl";
    /// The name of the raw file of the same run.
    const RAW_FILE: &str = "20261112T225914Z-6c935f82c118f7b3-estafette.raw.jsonl";
    /// The name of the raw file of another run.
    const RAW_FILE_OF_ANOTHER_RUN: &str = "20261112T225914Z-aaaaaaaaaaaaaaaa-estafette.raw.jsonl";
    /// The name of a second events file of the same run.
    const SECOND_EVENTS_FILE: &str = "20261112T225915Z-6c935f82c118f7b3-estafette.events.jsonl";

    /// A data home whose trace directory holds files of exactly these names.
    fn data_home_holding(label: &str, names: &[&str]) -> PathBuf {
        let data_home = fresh_directory_of_this_process_in(&std::env::temp_dir(), label).unwrap();
        let traces = traces_directory(&data_home);
        fs::create_dir_all(&traces).unwrap();
        for name in names {
            fs::write(traces.join(name), b"").unwrap();
        }
        data_home
    }

    #[test]
    fn observability_decision_4_the_one_run_of_a_data_home_is_its_events_file_and_its_raw_file() {
        let data_home = data_home_holding("trace-files-one-run", &[RAW_FILE, EVENTS_FILE]);

        let (events, raw) = trace_files_of_one_run(&data_home);
        remove_scratch(&data_home).unwrap();

        assert_eq!(events, traces_directory(&data_home).join(EVENTS_FILE));
        assert_eq!(raw, traces_directory(&data_home).join(RAW_FILE));
    }

    #[test]
    fn observability_decision_4_a_data_home_that_does_not_hold_exactly_one_runs_two_files_is_refused()
     {
        let layouts: [(&str, &[&str]); 4] = [
            ("trace-files-raw-alone", &[RAW_FILE]),
            (
                "trace-files-two-events",
                &[EVENTS_FILE, RAW_FILE, SECOND_EVENTS_FILE],
            ),
            (
                "trace-files-two-runs",
                &[EVENTS_FILE, RAW_FILE_OF_ANOTHER_RUN],
            ),
            (
                "trace-files-events-twice",
                &[EVENTS_FILE, SECOND_EVENTS_FILE],
            ),
        ];

        for (label, names) in layouts {
            let data_home = data_home_holding(label, names);

            let refused = catch_unwind(|| trace_files_of_one_run(&data_home)).is_err();
            remove_scratch(&data_home).unwrap();

            assert!(refused, "{label}");
        }
    }

    #[test]
    fn observability_decision_3_the_announcement_names_the_events_file_then_the_raw_file() {
        assert_eq!(
            announcement_of(Path::new("/traces/events"), Path::new("/traces/raw")),
            "writing the debug trace: /traces/events (safe to post) and /traces/raw (not safe to post)\n"
        );
    }
}
