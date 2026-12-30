//! The start of a session where its data directory cannot be written, decision 3 of spec/session-from-what-it-is-handed.md, through the shipped binary.

use super::handed_an_invitation::{invitation, line_of};
use super::*;

/// The length of a directory name that no socket address holds the path beneath.
const SOCKET_PATH_TOO_LONG: usize = 120;
/// The data directory, from the home.
const DEFAULT_DATA: &str = ".local/share/estafette";
impl Home {
    /// The data directory of the program.
    fn data_directory(&self) -> PathBuf {
        self.root.join(DEFAULT_DATA)
    }
}

/// The one line a session or the doctor tells of the trace it does without, of which the system would not make this directory.
fn told_of_no_trace_at(unmade: &Path) -> String {
    format!(
        "no debug trace is written: cannot create the trace directory {}: Permission denied (os error 13); once that is put right, the next start writes one\n",
        unmade.display()
    )
}

#[test]
fn runs_without_its_debug_trace_and_says_so_in_one_line_decision_3() {
    let home = Home::empty("no-trace");
    home.create_network_told_by_its_card(LOCAL);
    let data = home.data_directory();
    let home = home.with_unwritable(data);
    let mut session = home.start_session_beside_the_keeper("session", &[DEBUG]);

    session.shake_hands();

    session.join_as(LOCAL);
    assert_eq!(
        told_beside_the_usual_line(&session.standard_error()),
        told_of_no_trace_at(&home.data_directory().join("traces"))
    );
}

#[test]
fn has_every_other_command_end_without_its_debug_trace_as_before_decision_3() {
    let home = Home::empty("no-trace-others");
    home.create_network_told_by_its_card(LOCAL);
    let data = home.data_directory();
    let traces = data.join("traces");
    let home = home.with_unwritable(data);

    for (command, words) in [
        ("show-peers", &[][..]),
        ("tail", &[]),
        ("test-send", &[LOCAL, "hello"]),
    ] {
        let refused = home.run_beside_the_keeper(command, words);

        assert_eq!(refused.status.code(), Some(FAILURE_CODE), "{refused:?}");
        assert_eq!(
            String::from_utf8(refused.stderr).unwrap(),
            format!(
                "cannot create the trace directory {}: Permission denied (os error 13); run with --no-debug to write no trace\n",
                traces.display()
            )
        );
    }
}

impl Home {
    /// This home, whose every command from here on is given the runtime directory.
    fn with_runtime_directory_at(mut self, directory: &Path) -> Self {
        let directory = directory.to_str().unwrap().to_owned();
        self.variables.push(("XDG_RUNTIME_DIR", directory));
        self
    }
}

/// Refuses the commands that do without a trace where the disk cannot take one, as the bridge is refused, once the change made a directory of the trace unsafe.
#[track_caller]
fn assert_refused_for_an_unsafe_trace_directory(
    unsafe_directory: &str,
    change: impl Fn(&Path),
    found: &str,
    act: impl Fn(&Path) -> String,
) {
    let home = Home::empty("unsafe-trace");
    home.create_network_told_by_its_card(LOCAL);
    let traces = home.data_directory().join("traces");
    let refused_directory = home.data_directory().join(unsafe_directory);
    change(&refused_directory);
    let refused_directory = refused_directory.components().collect::<PathBuf>();

    let refusal = format!(
        "cannot create the trace directory {path}: {path} already exists and is {found}; it must be a directory of yours with no access for group or other{act}",
        path = refused_directory.display(),
        act = act(&refused_directory)
    );
    assert_eq!(
        home.cause_told_at_a_join_beside_the_keeper("unreachable", &[DEBUG]),
        refusal
    );
    let refused = home.run_beside_the_keeper("doctor", &[]);
    assert_eq!(refused.status.code(), Some(FAILURE_CODE), "{refused:?}");
    assert!(refused.stdout.is_empty(), "{refused:?}");
    assert_eq!(
        String::from_utf8(refused.stderr).unwrap(),
        format!("{refusal}\n")
    );
    assert!(
        fs::read_dir(traces).map_or(true, |mut files| files.next().is_none()),
        "a trace was written"
    );
}

#[test]
fn is_refused_a_trace_directory_that_is_not_private_as_the_bridge_is_decision_3() {
    let loosen = |directory: &Path| {
        fs::create_dir_all(directory).unwrap();
        fs::set_permissions(directory, Permissions::from_mode(LOOSE_DIRECTORY_MODE)).unwrap();
    };
    let loose = "mode 0755, which grants access to group or other";
    let close_it = |directory: &Path| format!(": run `chmod 700 '{}'`", directory.display());
    let do_without = |_: &Path| "; run with --no-debug to write no trace".to_owned();
    assert_refused_for_an_unsafe_trace_directory("traces", loosen, loose, close_it);
    assert_refused_for_an_unsafe_trace_directory("", loosen, loose, close_it);
    assert_refused_for_an_unsafe_trace_directory(
        "traces",
        |directory| {
            let elsewhere = directory.with_file_name("elsewhere");
            fs::create_dir(&elsewhere).unwrap();
            std::os::unix::fs::symlink(elsewhere, directory).unwrap();
        },
        "a symbolic link",
        do_without,
    );
    assert_refused_for_an_unsafe_trace_directory(
        "traces",
        |path| fs::write(path, "").unwrap(),
        "not a directory",
        do_without,
    );
}

/// Each check of the doctor's report with its verdict, in order.
fn verdicts_of(diagnosed: &Output) -> Vec<(&str, &str)> {
    std::str::from_utf8(&diagnosed.stdout)
        .unwrap()
        .lines()
        .map(|line| {
            let mut columns = line.split('\t');
            (columns.next().unwrap(), columns.next().unwrap())
        })
        .collect()
}

#[test]
fn has_the_doctor_judge_the_rest_where_its_user_may_not_enter_the_home_decision_7() {
    let home = Home::empty("closed-home-doctor");
    let closed = home.root.join("home");
    let home = home.with_closed(closed.clone());
    let mut home = home.handed(&line_of(&invitation()));
    home.variables
        .push(("HOME", closed.to_str().unwrap().to_owned()));

    let diagnosed = home.run(&["doctor", DEBUG]);

    let checks: Vec<&str> = verdicts_of(&diagnosed)
        .into_iter()
        .map(|(check, _verdict)| check)
        .collect();
    assert_eq!(checks, ["network", "relays", "peers"], "{diagnosed:?}");
    assert_eq!(verdicts_of(&diagnosed)[0].1, "pass", "{diagnosed:?}");
    let told = String::from_utf8(diagnosed.stderr).unwrap();
    assert_eq!(
        told_beside_the_usual_line(&told),
        told_of_no_trace_at(&closed.join(".local/share/estafette"))
    );
}

#[test]
fn is_told_at_its_join_that_the_runtime_directory_cannot_be_made_decision_3() {
    let home = Home::empty("no-runtime");
    home.create_network_told_by_its_card(LOCAL);
    let unwritable = home.root.join("runtime");
    let home = home.with_runtime_directory_at(&unwritable);
    let home = home.with_unwritable(unwritable.clone());

    let told = home.cause_told_at_a_join_beside_the_keeper("unreachable", &[]);

    assert!(
        told.starts_with(&format!(
            "cannot create {}/estafette-",
            unwritable.display()
        )),
        "{told}"
    );
    assert!(
        told.ends_with(
            ": Permission denied (os error 13); give the runtime directory another place through XDG_RUNTIME_DIR"
        ),
        "{told}"
    );
}

#[test]
fn is_told_at_its_join_that_the_data_directory_is_open_to_others_decision_3() {
    let home = Home::empty("loose-data");
    home.create_network_told_by_its_card(LOCAL);
    let data = home.data_directory();
    fs::set_permissions(&data, Permissions::from_mode(LOOSE_DIRECTORY_MODE)).unwrap();

    let told = home.cause_told_at_a_join_beside_the_keeper("unreachable", &[]);
    assert!(
        told.starts_with(&format!("cannot create {}: ", data.display())),
        "{told}"
    );
}

#[test]
fn is_told_of_the_variable_that_shortens_a_socket_path_too_long_for_the_system_decision_3() {
    let home = Home::empty("long-runtime");
    home.create_network_told_by_its_card(LOCAL);
    let runtime = home.root.join("r".repeat(SOCKET_PATH_TOO_LONG));
    let home = home.with_runtime_directory_at(&runtime);

    let told = home.cause_told_at_a_join_beside_the_keeper("unreachable", &[]);

    assert!(
        told.starts_with(&format!("cannot listen on {}/", runtime.display())),
        "{told}"
    );
    assert!(
        told.ends_with("; give the runtime directory a shorter path through XDG_RUNTIME_DIR"),
        "{told}"
    );
}
