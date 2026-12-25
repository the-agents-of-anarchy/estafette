//! The start of a session where its data directory cannot be written, decision 3 of spec/session-from-what-it-is-handed.md, through the shipped binary.

use super::*;

const DEBUG: &str = "--debug";

impl Home {
    /// The data directory of the program.
    fn data_directory(&self) -> PathBuf {
        self.root.join(".local/share/estafette")
    }
}

/// The one line a session tells of the trace it does without, whose directory the system would not make.
fn told_of_no_trace(home: &Home) -> String {
    format!(
        "this session writes no debug trace: cannot create the trace directory {}: Permission denied (os error 13); once that is put right, the next session writes one\n",
        home.data_directory().join("traces").display()
    )
}

#[test]
fn runs_without_its_debug_trace_and_says_so_in_one_line_decision_3() {
    let home = Home::empty("no-trace");
    home.create_network_told_by_its_card(LOCAL);
    let data = home.data_directory();
    let home = home.with_unwritable(data);
    let mut session = home.start_session("session", &[DEBUG]);

    session.shake_hands();

    assert_eq!(session.listed_cards(), [LOCAL]);
    assert_eq!(session.standard_error(), told_of_no_trace(&home));
}

#[test]
fn has_every_other_command_end_without_its_debug_trace_as_before_decision_3() {
    let home = Home::empty("no-trace-others");
    home.create_network_told_by_its_card(LOCAL);
    let data = home.data_directory();
    let traces = data.join("traces");
    let home = home.with_unwritable(data);

    for arguments in [
        &["doctor"][..],
        &["show-peers"],
        &["tail", LOCAL],
        &["test-send", LOCAL, LOCAL, "hello"],
    ] {
        let refused = home.run(arguments);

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
