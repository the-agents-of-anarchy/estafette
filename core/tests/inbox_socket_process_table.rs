use std::process::{Command, Stdio};

use estafette::inbox::socket::{OperatingSystemProcessTable, ProcessTable};

#[test]
fn spec_3_3_operating_system_process_table_sees_this_process_and_not_a_reaped_child() {
    let mut child = Command::new("cat").stdin(Stdio::piped()).spawn().unwrap();
    let child_id = child.id();
    assert!(OperatingSystemProcessTable.is_known_to_run(child_id));
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(OperatingSystemProcessTable.is_known_to_run(std::process::id()));
    assert!(!OperatingSystemProcessTable.is_known_to_run(child_id));
}
