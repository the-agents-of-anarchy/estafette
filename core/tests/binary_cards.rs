use std::ffi::OsStr;
use std::fs::Permissions;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use estafette::keys::{parse_secret_key, render_public_key};
use serde_json::{Value, json};

#[path = "common/bounded_command.rs"]
mod bounded_command;
mod common;
#[cfg(test)]
#[path = "common/files_under_a_root.rs"]
mod files_under_a_root;
#[path = "common/fresh_root_for_a_socket.rs"]
mod fresh_root_for_a_socket;
#[path = "common/real_keeper.rs"]
mod real_keeper;
#[path = "common/remove_scratch.rs"]
mod remove_scratch;
#[path = "common/runtime_directory.rs"]
mod runtime_directory;
use runtime_directory::runtime_directory_of;

use bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound, wait_with_output_within};
use common::this_process_directory;
use files_under_a_root::{
    beside_the_keeper, binary, create_network, program_under, type_to_the_keeper,
};

const SCRATCH_PREFIX: &str = "estafette-binary-cards";
const BINARY: &str = env!("CARGO_BIN_EXE_estafette");
const NETWORK: &str = "acme";

/// The directory of the network's cards beneath a scratch root.
fn cards_directory_of(root: &Path) -> PathBuf {
    root.join(format!("data/estafette/cards/{NETWORK}"))
}

/// Tolerates a failed cleanup only while the test is already failing, and reports it on standard error.
fn tolerate_failed_cleanup_only_while_panicking(cleanup: io::Result<()>, what: &str) {
    if let Err(failure) = cleanup {
        let report = format!("{what}: {failure}");
        assert!(std::thread::panicking(), "{report}");
        drop(writeln!(io::stderr(), "{report}"));
    }
}
const NO_DEBUG: &str = "--no-debug";
const USAGE_ERROR_CODE: i32 = 2;
const PERMISSION_BITS: u32 = 0o777;
const PRIVATE_DIRECTORY_MODE: u32 = 0o700;
const KEY_FILE_MODE: u32 = 0o600;
/// A umask that clears the owner's read bit, which a file written with the default mode would lose.
#[cfg(feature = "relay")]
const READ_BLOCKING_UMASK: &str = "0400";
/// A umask that clears the owner's search bit, which a directory made with the default mode would lose.
const SEARCH_BLOCKING_UMASK: &str = "0100";
/// A umask that clears nothing.
const PERMISSIVE_UMASK: &str = "0000";
/// The umasks a key file must come out of owner read-write alone (spec 3.3).
#[cfg(feature = "relay")]
const KEY_FILE_UMASKS: [&str; 2] = [READ_BLOCKING_UMASK, PERMISSIVE_UMASK];
/// The umasks a program directory must come out of owner-only (spec 3.3).
const DIRECTORY_UMASKS: [&str; 2] = [SEARCH_BLOCKING_UMASK, PERMISSIVE_UMASK];

/// A shell script that runs its command with no file allowed to grow past nothing, each write failing with an error in place of a signal.
const RUN_WITH_EVERY_FILE_WRITE_FAILING: &str = "ulimit -f 0; trap '' XFSZ; exec \"$0\" \"$@\"";

fn run_binary_under_umask(
    root: &Path,
    umask: &str,
    arguments: &[impl AsRef<OsStr>],
) -> io::Result<Output> {
    program_under(root, "sh")
        .args(["-c", &format!("umask {umask}; exec \"$0\" \"$@\""), BINARY])
        .args(arguments)
        .output_within(COMMAND_ENDS_WITHIN)
}

fn stderr_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn require_success(output: &Output) -> io::Result<()> {
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(stderr_text(output)))
    }
}

fn mode_of(path: &Path) -> io::Result<u32> {
    Ok(std::fs::metadata(path)?.permissions().mode() & PERMISSION_BITS)
}

fn run_binary(root: &Path, arguments: &[impl AsRef<OsStr>]) -> io::Result<Output> {
    binary(root)
        .args(arguments)
        .output_within(COMMAND_ENDS_WITHIN)
}

#[test]
fn binary_tells_its_version_with_no_environment_and_writes_nothing_of_release_decision_3() {
    let empty = common::scratch_root(SCRATCH_PREFIX, "version").unwrap();
    let told = Command::new(BINARY)
        .arg("--version")
        .env_clear()
        .current_dir(&empty)
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();
    assert_eq!(stderr_text(&told), "");
    assert_eq!(
        String::from_utf8(told.stdout).unwrap(),
        format!("estafette {}\n", env!("CARGO_PKG_VERSION"))
    );
    assert_eq!(told.status.code(), Some(0));
    assert_eq!(std::fs::read_dir(&empty).unwrap().count(), 0);
    remove_scratch::remove_scratch(&empty).unwrap();
}

const MAKE_KEY: &str = "make-key";
/// The text that tells a member's key from a public one.
const KEY_BEGINNING: &str = "estafette-key-1:";
const KEY_HEX_CHARACTERS: usize = 64;

/// Whether the bytes are one key as it is handed over: its beginning, its lowercase hexadecimal digits and one line end.
fn is_one_key_line(bytes: &[u8]) -> bool {
    bytes
        .strip_prefix(KEY_BEGINNING.as_bytes())
        .and_then(|rest| rest.strip_suffix(b"\n"))
        .is_some_and(|digits| {
            digits.len() == KEY_HEX_CHARACTERS
                && digits
                    .iter()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        })
}

#[test]
fn binary_make_key_prints_one_key_alone_needing_no_home_and_writing_no_file_of_a_key_is_handed_in_decision_4()
 {
    let empty = common::scratch_root(SCRATCH_PREFIX, "make_key").unwrap();

    let made = Command::new(BINARY)
        .arg(MAKE_KEY)
        .env_clear()
        .current_dir(&empty)
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();

    assert_eq!(made.status.code(), Some(0), "{}", stderr_text(&made));
    assert!(
        made.stderr.is_empty(),
        "{} bytes on standard error",
        made.stderr.len()
    );
    assert!(
        is_one_key_line(&made.stdout),
        "{} bytes on standard output",
        made.stdout.len()
    );
    assert_eq!(std::fs::read_dir(&empty).unwrap().count(), 0);
    remove_scratch::remove_scratch(&empty).unwrap();
}

#[test]
fn binary_make_key_prints_another_key_at_each_run_of_a_key_is_handed_in_decision_4() {
    let root = common::scratch_root(SCRATCH_PREFIX, "make_key_twice").unwrap();

    let first = run_binary(&root, &[MAKE_KEY]).unwrap();
    let second = run_binary(&root, &[MAKE_KEY]).unwrap();

    assert!(is_one_key_line(&first.stdout), "{}", stderr_text(&first));
    assert!(is_one_key_line(&second.stdout), "{}", stderr_text(&second));
    assert!(first.stdout != second.stdout, "two runs printed one key");
}

#[test]
fn binary_make_key_with_standard_output_closed_or_full_fails_and_writes_the_key_nowhere_of_a_key_is_handed_in_decision_4()
 {
    let root = common::scratch_root(SCRATCH_PREFIX, "make_key_unwritable").unwrap();
    let (reader, closed) = io::pipe().unwrap();
    drop(reader);
    let mut on_a_closed_pipe = binary(&root);
    on_a_closed_pipe.arg(MAKE_KEY).stdout(closed);
    let full = root.join("full");
    let mut on_a_full_disk = program_under(&root, "sh");
    on_a_full_disk
        .args(["-c", RUN_WITH_EVERY_FILE_WRITE_FAILING, BINARY, MAKE_KEY])
        .stdout(std::fs::File::create(&full).unwrap());

    for (mut command, cause) in [
        (on_a_closed_pipe, "Broken pipe (os error 32)"),
        (on_a_full_disk, "File too large (os error 27)"),
    ] {
        let child = command
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let failed = wait_with_output_within(child, COMMAND_ENDS_WITHIN).unwrap();

        assert_eq!(failed.status.code(), Some(1), "{cause}");
        assert!(
            stderr_text(&failed) == format!("cannot write the result: {cause}\n"),
            "{cause}: {} bytes on standard error",
            failed.stderr.len()
        );
    }
    assert_eq!(std::fs::metadata(&full).unwrap().len(), 0);
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
}

#[test]
fn binary_help_of_make_key_says_who_holds_the_key_and_where_it_goes_of_a_key_is_handed_in_decision_4()
 {
    let root = common::scratch_root(SCRATCH_PREFIX, "make_key_help").unwrap();
    let help_told = |arguments: &[&str]| {
        String::from_utf8(run_binary(&root, arguments).unwrap().stdout).unwrap()
    };

    let program = help_told(&["--help"]);
    let short = help_told(&[MAKE_KEY, "-h"]);
    let long = help_told(&[MAKE_KEY, "--help"]);

    let about = "Print a new key for ESTAFETTE_KEY; whoever has it is that member";
    assert!(program.contains(about), "{program}");
    assert!(short.starts_with(&format!("{about}\n\nUsage: ")), "{short}");
    assert!(
        long.starts_with(&format!(
            "{about}.\nThe key is one line on standard output, `estafette-key-1:` and 64 hexadecimal digits; no file is read or written.\n\nUsage: "
        )),
        "{long}"
    );
}

#[test]
fn binary_usage_error_exits_two_of_spec_3_13() {
    let root = common::scratch_root(SCRATCH_PREFIX, "usage").unwrap();
    let missing_arguments = run_binary(&root, &["test-send", "ben"]).unwrap();
    assert_eq!(
        missing_arguments.status.code(),
        Some(USAGE_ERROR_CODE),
        "{}",
        stderr_text(&missing_arguments)
    );
    assert_eq!(missing_arguments.stdout, Vec::<u8>::new());
    let unknown_command = run_binary(&root, &["no-such-command"]).unwrap();
    assert_eq!(
        unknown_command.status.code(),
        Some(USAGE_ERROR_CODE),
        "{}",
        stderr_text(&unknown_command)
    );
}

/// Each command that a person once typed to estafette, beside the one of the keeper that took its place.
const TAKEN_BY_THE_KEEPER: [(&[&str], &str); 10] = [
    (&["create-card"], "create <name>"),
    (&["list-cards"], "list"),
    (&["network"], "network --help"),
    (&["network", "create"], "network create <network>"),
    (&["network", "join"], "network join '<invitation>'"),
    (
        &["network", "add-host"],
        "network add-host <network> '<host address line>'",
    ),
    (
        &["network", "show-invitation"],
        "network show-invitation <network>",
    ),
    (
        &["network", "show-owner-key"],
        "network show-owner-key <network>",
    ),
    (
        &["network", "prepare-host"],
        "network prepare-host <network> '<domain>'",
    ),
    (
        &["network", "certify"],
        "network certify <network> '<host address line>'",
    ),
];

#[test]
fn binary_refuses_each_command_that_the_keeper_has_taken_by_the_name_it_has_there_of_the_program_keeps_no_identity_file_point_8()
 {
    let root = common::scratch_root(SCRATCH_PREFIX, "taken_by_the_keeper").unwrap();
    for (typed, of_the_keeper) in TAKEN_BY_THE_KEEPER {
        for (before, further) in [
            (&[][..], &[][..]),
            (&[], &["--help"]),
            (&[], &["acme", "anna"]),
            (&[], &["what-was-handed"]),
            (&["help"], &[]),
        ] {
            let refused = run_binary(&root, &[before, typed, further].concat()).unwrap();

            assert_eq!(refused.status.code(), Some(USAGE_ERROR_CODE), "{typed:?}");
            assert_eq!(refused.stdout, Vec::<u8>::new(), "{typed:?} {further:?}");
            assert_eq!(
                stderr_text(&refused),
                format!(
                    "`estafette {}` is a command of the keeper now: `estafette-keeper {of_the_keeper}`\n",
                    typed.join(" ")
                ),
                "{further:?}"
            );
        }
    }
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
    let help = run_binary(&root, &["--help"]).unwrap();
    let listed = String::from_utf8(help.stdout).unwrap();
    let taken: Vec<&str> = commands_listed_in(&listed)
        .filter(|command| {
            TAKEN_BY_THE_KEEPER
                .iter()
                .any(|(typed, _)| typed[0] == *command)
        })
        .collect();
    assert_eq!(taken, Vec::<&str>::new());
}

/// Each command that once took a network's name, with the arguments it takes now.
const ONCE_TOOK_A_NETWORK: &[(&str, &[&str])] = &[
    ("mcp", &[]),
    ("doctor", &[]),
    ("show-peers", &[]),
    ("tail", &[]),
    ("test-send", &["ben", "hello there"]),
    #[cfg(feature = "relay")]
    ("run-infrastructure", &["0.0.0.0", "relay.example"]),
];

/// What standard error says of a run that ended by a usage error, with nothing on standard output.
#[track_caller]
fn sentence_of_the_refusal(refused: &Output) -> String {
    assert_eq!(refused.status.code(), Some(USAGE_ERROR_CODE));
    assert_eq!(refused.stdout, Vec::<u8>::new());
    stderr_text(refused)
}

#[test]
fn binary_answers_a_networks_name_after_a_command_by_what_stands_in_its_place_of_the_program_keeps_no_identity_file_point_8()
 {
    let root = common::scratch_root(SCRATCH_PREFIX, "network_after_a_command").unwrap();
    for (command, own) in ONCE_TOOK_A_NETWORK {
        for named in [&[NETWORK][..], &["--no-debug", NETWORK]] {
            let refused = run_binary(&root, &[&[*command], named, own].concat()).unwrap();

            assert_eq!(
                sentence_of_the_refusal(&refused),
                format!(
                    "no command of `estafette` takes a network's name any more: `estafette-keeper run {command}` is the command on a network that is kept here, and ESTAFETTE_NETWORK tells the keeper its name\n"
                )
            );
        }
    }
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
}

#[test]
fn binary_answers_the_flag_for_the_cards_by_what_stands_in_its_place_of_the_program_keeps_no_identity_file_point_8()
 {
    let root = common::scratch_root(SCRATCH_PREFIX, "cards_after_a_command").unwrap();
    for (command, own) in ONCE_TOOK_A_NETWORK {
        for named in [
            &["--cards-dir", "/srv/cards"][..],
            &["--cards-dir=/srv/cards"],
        ] {
            let refused = run_binary(&root, &[&[*command], named, own].concat()).unwrap();

            assert_eq!(
                sentence_of_the_refusal(&refused),
                format!(
                    "no command of `estafette` takes `--cards-dir` any more: `estafette-keeper run {command}` is the command with the cards that are kept here, and ESTAFETTE_CARDS_DIR tells the keeper their directory\n"
                )
            );
        }
    }
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
}

#[test]
fn binary_refuses_what_never_was_a_networks_name_or_the_flag_for_the_cards_in_the_parsers_words_of_the_program_keeps_no_identity_file_point_8()
 {
    let root = common::scratch_root(SCRATCH_PREFIX, "never_was_a_name").unwrap();
    for (arguments, said) in [
        (
            &["make-key", NETWORK][..],
            "unexpected argument 'acme' found",
        ),
        (
            &["mcp", "Not A Name"],
            "unexpected argument 'Not A Name' found",
        ),
        (
            &["test-send", "--cards"],
            "unexpected argument '--cards' found",
        ),
        #[cfg(feature = "relay")]
        (
            &["run-infrastructure", "localhost", "relay.example"],
            "invalid value 'localhost' for '<BIND_ADDRESS>'",
        ),
    ] {
        let told = sentence_of_the_refusal(&run_binary(&root, arguments).unwrap());

        assert!(told.contains(said), "{told}");
    }
}

const LEFTOVER_PREFIX: &str = "estafette-scratch-root-leftover";
const LEFTOVER_TEST_NAME: &str = "planted";
const MADE_NOWHERE_TEST_NAME: &str = "made_nowhere";
const REMOVED_NOWHERE_TEST_NAME: &str = "removed_nowhere";
const EXHAUSTED_TEST_NAME: &str = "exhausted";
const TAKEN_CHILD_NAME: &str = "taken";
const UNLISTABLE_PARENT: &str = "config";
const PLANTED_FILE: &str = "config/estafette/networks/acme.toml";
const PLANTED_FILE_TEXT: &str = "an earlier run's network";
const ABSENT_NAME: &str = "absent";
const UNMADE_CHILD_NAME: &str = "child";
const UNLISTABLE_PARENT_MODE: u32 = 0o377;
const LISTABLE_PARENT_MODE: u32 = 0o700;

fn plant_leftover_that_cannot_be_listed_or_removed(leftover: &Path) -> io::Result<()> {
    let planted_file = leftover.join(PLANTED_FILE);
    std::fs::create_dir_all(planted_file.parent().unwrap_or(leftover))?;
    std::fs::write(planted_file, PLANTED_FILE_TEXT)?;
    std::fs::set_permissions(
        leftover.join(UNLISTABLE_PARENT),
        Permissions::from_mode(UNLISTABLE_PARENT_MODE),
    )
}

fn clear_planted_leftover(leftover: &Path) -> io::Result<()> {
    std::fs::set_permissions(
        leftover.join(UNLISTABLE_PARENT),
        Permissions::from_mode(LISTABLE_PARENT_MODE),
    )?;
    remove_scratch::remove_scratch(leftover)
}

/// A planted leftover cleared when this value drops, so a failing assertion leaves nothing in the temp directory, a clearing that fails failing the test unless it is already failing.
struct PlantedLeftover {
    path: PathBuf,
}

impl Drop for PlantedLeftover {
    fn drop(&mut self) {
        tolerate_failed_cleanup_only_while_panicking(
            clear_planted_leftover(&self.path),
            "planted leftover not cleared",
        );
    }
}

#[test]
fn scratch_root_hands_out_an_empty_root_though_an_earlier_run_left_an_unremovable_one_under_its_name()
 {
    let leftover = PlantedLeftover {
        path: std::env::temp_dir().join(format!(
            "{LEFTOVER_PREFIX}-{LEFTOVER_TEST_NAME}-{}",
            std::process::id()
        )),
    };
    plant_leftover_that_cannot_be_listed_or_removed(&leftover.path).unwrap();

    let root = common::scratch_root(LEFTOVER_PREFIX, LEFTOVER_TEST_NAME).unwrap();

    assert_eq!(root.parent(), leftover.path.parent());
    let leftover_name = leftover.path.file_name().unwrap().to_string_lossy();
    let root_name = root.file_name().unwrap().to_string_lossy();
    assert!(
        root_name
            .strip_prefix(&format!("{leftover_name}-"))
            .is_some_and(|number| number.parse::<u32>().is_ok()),
        "{} was not handed out as the leftover's name {} and a number",
        root.display(),
        leftover.path.display()
    );
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
    remove_scratch::remove_scratch(&root).unwrap();
}

#[test]
fn scratch_directory_that_cannot_be_made_fails_naming_its_path_and_the_cause() {
    let root = common::scratch_root(LEFTOVER_PREFIX, MADE_NOWHERE_TEST_NAME).unwrap();
    let absent_parent = root.join(ABSENT_NAME);

    let failure =
        common::fresh_directory::fresh_directory_in(&absent_parent, UNMADE_CHILD_NAME).unwrap_err();

    assert_eq!(failure.kind(), io::ErrorKind::NotFound);
    assert!(
        failure.to_string().starts_with(&format!(
            "{}: ",
            absent_parent.join(UNMADE_CHILD_NAME).display()
        )),
        "{failure}"
    );
    remove_scratch::remove_scratch(&root).unwrap();
}

#[test]
fn scratch_directory_whose_every_numbered_name_is_taken_fails_naming_its_parent_and_the_name() {
    let root = common::scratch_root(LEFTOVER_PREFIX, EXHAUSTED_TEST_NAME).unwrap();
    std::fs::create_dir(root.join(TAKEN_CHILD_NAME)).unwrap();
    for number in 1..=common::fresh_directory::NUMBERED_NAMES_TRIED {
        std::fs::create_dir(root.join(format!("{TAKEN_CHILD_NAME}-{number}"))).unwrap();
    }

    let failure = common::fresh_directory::fresh_directory_in(&root, TAKEN_CHILD_NAME).unwrap_err();

    assert_eq!(failure.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(
        failure.to_string(),
        format!(
            "{}: every numbered name of {TAKEN_CHILD_NAME} is taken",
            root.display()
        )
    );
    remove_scratch::remove_scratch(&root).unwrap();
}

#[test]
fn scratch_path_that_cannot_be_removed_fails_naming_its_path_and_the_cause() {
    let root = common::scratch_root(LEFTOVER_PREFIX, REMOVED_NOWHERE_TEST_NAME).unwrap();
    let absent = root.join(ABSENT_NAME);

    let failure = remove_scratch::remove_scratch(&absent).unwrap_err();

    assert_eq!(failure.kind(), io::ErrorKind::NotFound);
    assert!(
        failure
            .to_string()
            .starts_with(&format!("{}: ", absent.display())),
        "{failure}"
    );
    remove_scratch::remove_scratch(&root).unwrap();
}

#[test]
fn binary_program_directories_are_owner_only_under_any_umask_of_spec_3_3() {
    for umask in DIRECTORY_UMASKS {
        let root = common::scratch_root(SCRATCH_PREFIX, &format!("dir_modes_{umask}")).unwrap();
        for base in ["config", "data", "runtime"] {
            std::fs::create_dir(root.join(base)).unwrap();
        }
        let listed =
            run_binary_under_umask(&root, umask, &beside_the_keeper("show-peers", &[NO_DEBUG]))
                .unwrap();
        assert_eq!(
            listed.status.code(),
            Some(0),
            "umask {umask}: {}",
            stderr_text(&listed)
        );
        for created in ["config/estafette", "data/estafette"] {
            assert_eq!(
                mode_of(&root.join(created)).unwrap(),
                PRIVATE_DIRECTORY_MODE,
                "{created}, umask {umask}"
            );
        }
        let runtime_directories: Vec<_> = std::fs::read_dir(root.join("runtime"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(runtime_directories.len(), 1);
        assert_eq!(
            mode_of(&runtime_directories[0]).unwrap(),
            PRIVATE_DIRECTORY_MODE,
            "runtime, umask {umask}"
        );
    }
}

/// The relay domain a host is run with, whose certificate is never obtained since the run ends at the missing host certificate.
#[cfg(feature = "relay")]
const HOST_KEY_RELAY_DOMAIN: &str = "relay.example.test";
/// The address a host is run with, never bound since the run ends at the missing host certificate.
#[cfg(feature = "relay")]
const HOST_KEY_BIND_ADDRESS: &str = "127.0.0.1";
/// The exit code of a host run that ends at its missing certificate, after it wrote its key (spec 3.14).
#[cfg(feature = "relay")]
const MISSING_CERTIFICATE_EXIT_CODE: i32 = 1;
/// The arguments of a host run beside the keeper that ends at its missing certificate, after it wrote its key (spec 3.14).
#[cfg(feature = "relay")]
fn run_infrastructure_arguments() -> Vec<String> {
    beside_the_keeper(
        "run-infrastructure",
        &[HOST_KEY_BIND_ADDRESS, HOST_KEY_RELAY_DOMAIN],
    )
}
/// The length of a secret key's file: the key in lowercase hexadecimal and a newline.
#[cfg(feature = "relay")]
const SECRET_KEY_HEX_FILE_LENGTH: usize = 65;

#[cfg(feature = "relay")]
#[test]
fn binary_host_key_is_owner_read_write_under_any_umask_of_spec_3_3() {
    for umask in KEY_FILE_UMASKS {
        let root =
            common::scratch_root(SCRATCH_PREFIX, &format!("host_key_modes_{umask}")).unwrap();
        create_network(&root, NETWORK);

        let started =
            run_binary_under_umask(&root, umask, &run_infrastructure_arguments()).unwrap();

        assert_eq!(
            started.status.code(),
            Some(MISSING_CERTIFICATE_EXIT_CODE),
            "umask {umask}: {}",
            stderr_text(&started)
        );
        assert_eq!(
            mode_of(&host_key_file_of(&root)).unwrap(),
            KEY_FILE_MODE,
            "host key, umask {umask}"
        );
    }
}

#[cfg(feature = "relay")]
fn infrastructure_directory_of(root: &Path) -> PathBuf {
    root.join("data/estafette/infra")
}

#[cfg(feature = "relay")]
fn host_key_file_of(root: &Path) -> PathBuf {
    infrastructure_directory_of(root).join(format!("{NETWORK}.key"))
}

#[cfg(feature = "relay")]
fn run_infrastructure_of(root: &Path) -> io::Result<Output> {
    run_binary(root, &run_infrastructure_arguments())
}

#[cfg(feature = "relay")]
fn names_in(directory: &Path) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(directory)? {
        names.push(entry?.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    Ok(names)
}

#[cfg(feature = "relay")]
#[test]
fn binary_first_run_leaves_the_whole_host_key_owner_only_and_no_temporary_name_of_spec_3_3() {
    let root = common::scratch_root(SCRATCH_PREFIX, "host_key_whole").unwrap();
    create_network(&root, NETWORK);

    let started = run_infrastructure_of(&root).unwrap();

    assert_eq!(
        started.status.code(),
        Some(MISSING_CERTIFICATE_EXIT_CODE),
        "{}",
        stderr_text(&started)
    );
    let infrastructure = infrastructure_directory_of(&root);
    let key_file = host_key_file_of(&root);
    assert_eq!(
        std::fs::read_to_string(&key_file).unwrap().len(),
        SECRET_KEY_HEX_FILE_LENGTH
    );
    assert_eq!(mode_of(&key_file).unwrap(), KEY_FILE_MODE);
    assert_eq!(
        names_in(&infrastructure).unwrap(),
        vec![format!("{NETWORK}.key")]
    );
}

#[cfg(feature = "relay")]
#[test]
fn binary_host_key_whose_link_is_refused_ends_the_start_with_the_system_error_and_leaves_no_key_of_spec_3_3()
 {
    let root = common::scratch_root(SCRATCH_PREFIX, "host_key_link_refused").unwrap();
    create_network(&root, NETWORK);
    let infrastructure = infrastructure_directory_of(&root);
    std::fs::create_dir_all(&infrastructure).unwrap();
    std::fs::set_permissions(
        &infrastructure,
        Permissions::from_mode(PRIVATE_DIRECTORY_MODE),
    )
    .unwrap();
    let key_file = host_key_file_of(&root);
    let taken_name_pointing_nowhere = root.join("nowhere");
    std::os::unix::fs::symlink(&taken_name_pointing_nowhere, &key_file).unwrap();

    let started = run_infrastructure_of(&root).unwrap();

    assert_eq!(started.status.code(), Some(1), "{}", stderr_text(&started));
    let message = stderr_text(&started);
    assert!(
        message.contains(&format!(
            "{}: File exists (os error 17)",
            key_file.display()
        )),
        "{message}"
    );
    assert!(!taken_name_pointing_nowhere.exists());
    assert_eq!(
        names_in(&infrastructure).unwrap(),
        vec![format!("{NETWORK}.key")]
    );
}

/// The commands that the help of a command lists, but the one that prints help.
fn commands_listed_in(help: &str) -> impl Iterator<Item = &str> {
    help.split_once("Commands:\n")
        .into_iter()
        .flat_map(|(_, listed)| listed.lines().take_while(|line| !line.is_empty()))
        .filter_map(|line| line.split_whitespace().next())
        .filter(|command| *command != "help")
}

#[test]
fn binary_no_help_of_any_command_calls_a_member_a_handle_of_five_tools_decision_6() {
    let root = common::scratch_root(SCRATCH_PREFIX, "no_handle_help").unwrap();
    let mut unread = vec![Vec::<String>::new()];
    let mut read = Vec::new();
    while let Some(command) = unread.pop() {
        for flag in ["--help", "-h"] {
            let arguments: Vec<&str> = command.iter().map(String::as_str).chain([flag]).collect();
            let help = String::from_utf8(run_binary(&root, &arguments).unwrap().stdout).unwrap();
            assert!(
                !help.to_lowercase().contains("handle"),
                "{arguments:?}: {help}"
            );
            if flag == "--help" {
                unread.extend(commands_listed_in(&help).map(|listed| {
                    let mut deeper = command.clone();
                    deeper.push(listed.to_owned());
                    deeper
                }));
            }
        }
        read.push(command.join(" "));
    }
    for command in ["show-peers", "tail", "test-send", "doctor", "make-network"] {
        assert!(read.iter().any(|found| found == command), "{read:?}");
    }
}

#[test]
fn binary_test_send_refuses_a_name_outside_the_grammar_calling_it_a_name_of_five_tools_decision_6()
{
    let root = common::scratch_root(SCRATCH_PREFIX, "bad_name_to_send_to").unwrap();

    let refused = run_binary(&root, &beside_the_keeper("test-send", &["BEN", "hi"])).unwrap();

    assert_eq!(refused.status.code(), Some(USAGE_ERROR_CODE));
    let told = stderr_text(&refused);
    assert!(
        told.starts_with("error: invalid value 'BEN' for '<NAME>': local name must be an announced name, or an announced name followed by - and an integer of at least 2 "),
        "{told}"
    );
    assert!(!told.to_lowercase().contains("handle"), "{told}");
}

const MCP_COMMAND: &str = "mcp";
/// The name of the runtime directory the MCP server needs, which binds its inbox socket there.
const SHORT_RUNTIME_NAME: &str = "ebc-mcp-runtime";
const MCP_ANSWERS_WITHIN: Duration = Duration::from_secs(20);
const MCP_INITIALIZE_ID: u64 = 1;
const MCP_JOIN_TOOL_CALL_ID: u64 = 2;
const MCP_JOIN_TOOL: &str = "join";
const JSON_RPC_VERSION: &str = "2.0";
const MCP_INITIALIZE_METHOD: &str = "initialize";
const MCP_INITIALIZED_NOTIFICATION: &str = "notifications/initialized";
const MCP_TOOL_CALL_METHOD: &str = "tools/call";
const MCP_PROTOCOL_VERSION: &str = "2025-06-18";
const MCP_STANDARD_ERROR_FILE: &str = "mcp-standard-error";
/// A directory removed when this value drops, whether the test passed or failed, a removal that fails failing the test unless it is already failing.
struct RemovedOnDrop {
    path: PathBuf,
}

impl Drop for RemovedOnDrop {
    fn drop(&mut self) {
        tolerate_failed_cleanup_only_while_panicking(
            remove_scratch::remove_scratch(&self.path),
            "directory not removed",
        );
    }
}

/// A child process killed and reaped when this value drops, whether the test passed or failed.
struct KilledOnDrop(Child);

impl Drop for KilledOnDrop {
    fn drop(&mut self) {
        drop(self.0.kill());
        drop(self.0.wait());
    }
}

/// The answer of the MCP server started with the arguments to a join under the card's name, its inbox socket in the short runtime directory, read within `MCP_ANSWERS_WITHIN`, failing with the condition's name when the server ends or stays silent first.
fn mcp_answer_to_a_join_of(
    root: &Path,
    short_runtime: &Path,
    arguments: &[impl AsRef<OsStr>],
    card: &str,
) -> io::Result<Value> {
    let standard_error_file = root.join(MCP_STANDARD_ERROR_FILE);
    let mut server = KilledOnDrop(
        binary(root)
            .env("XDG_RUNTIME_DIR", short_runtime)
            .args(arguments)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(std::fs::File::create(&standard_error_file)?)
            .spawn()?,
    );
    let mut requests = server
        .0
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("the server's standard input is not piped"))?;
    let answers = BufReader::new(
        server
            .0
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("the server's standard output is not piped"))?,
    );
    let (answered, answer_lines) = mpsc::channel();
    std::thread::spawn(move || {
        for line in answers.lines() {
            if answered.send(line).is_err() {
                break;
            }
        }
    });
    for request in [
        json!({"jsonrpc": JSON_RPC_VERSION, "id": MCP_INITIALIZE_ID, "method": MCP_INITIALIZE_METHOD, "params": {"protocolVersion": MCP_PROTOCOL_VERSION, "capabilities": {}, "clientInfo": {"name": "probe", "version": "0"}}}),
        json!({"jsonrpc": JSON_RPC_VERSION, "method": MCP_INITIALIZED_NOTIFICATION}),
        json!({"jsonrpc": JSON_RPC_VERSION, "id": MCP_JOIN_TOOL_CALL_ID, "method": MCP_TOOL_CALL_METHOD, "params": {"name": MCP_JOIN_TOOL, "arguments": {"name": card}}}),
    ] {
        writeln!(requests, "{request}")?;
    }
    loop {
        let line = answer_lines
            .recv_timeout(MCP_ANSWERS_WITHIN)
            .map_err(|failure| {
                io::Error::other(format!(
                    "an answer to the join within {MCP_ANSWERS_WITHIN:?}, the server ending or staying silent first: {failure}; its standard error: {}",
                    std::fs::read_to_string(&standard_error_file).unwrap_or_default()
                ))
            })??;
        let answer: Value = serde_json::from_str(&line).map_err(io::Error::other)?;
        if answer.get("id").and_then(Value::as_u64) == Some(MCP_JOIN_TOOL_CALL_ID) {
            return Ok(answer);
        }
    }
}

#[test]
fn binary_make_key_prints_the_key_that_the_variable_takes_of_a_key_is_handed_in_decision_4() {
    let root = common::scratch_root(SCRATCH_PREFIX, "make_key_handed").unwrap();
    let made = run_binary(&root, &[MAKE_KEY]).unwrap();
    require_success(&made).unwrap();
    let key_line = String::from_utf8(made.stdout).unwrap();
    let digits = key_line.strip_prefix(KEY_BEGINNING).unwrap();
    let public_key = render_public_key(&parse_secret_key(digits).unwrap().public());

    let diagnosed = binary(&root)
        .args(beside_the_keeper("doctor", &[NO_DEBUG]))
        .env("ESTAFETTE_KEY", &key_line)
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();

    let report = String::from_utf8(diagnosed.stdout).unwrap();
    assert!(
        report.contains(&format!(
            "\nkey\tpass\ta session started here is handed its key by `ESTAFETTE_KEY`; its public key is {public_key}\n"
        )),
        "{report}"
    );
}

#[test]
fn binary_make_key_prints_a_key_whose_digits_a_key_file_holds_and_a_session_joins_with_of_a_key_is_handed_in_decision_4()
 {
    let root = common::scratch_root(SCRATCH_PREFIX, "make_key_joins").unwrap();
    let made = run_binary(&root, &[MAKE_KEY]).unwrap();
    require_success(&made).unwrap();
    let key_line = String::from_utf8(made.stdout).unwrap();
    let cards = cards_directory_of(&root);
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(PRIVATE_DIRECTORY_MODE)
        .create(&cards)
        .unwrap();
    let key_file = cards.join("anna.key");
    let digits = key_line.strip_prefix(KEY_BEGINNING).unwrap();
    std::fs::write(&key_file, digits).unwrap();
    std::fs::set_permissions(&key_file, Permissions::from_mode(KEY_FILE_MODE)).unwrap();

    create_network(&root, NETWORK);
    let carded = type_to_the_keeper(&root, &["create", "anna"]);
    let short_runtime = RemovedOnDrop {
        path: fresh_root_for_a_socket::fresh_root_for_a_socket(SHORT_RUNTIME_NAME).unwrap(),
    };
    let answer = mcp_answer_to_a_join_of(
        &root,
        &short_runtime.path,
        &beside_the_keeper(MCP_COMMAND, &[]),
        "anna",
    )
    .unwrap();

    let public_of_the_made_key = render_public_key(&parse_secret_key(digits).unwrap().public());
    assert_eq!(carded, format!("{public_of_the_made_key}\n"));
    let told: Value =
        serde_json::from_str(answer["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(told["joined"], "anna", "{answer}");
}

const GROUP_OTHER_READABLE_DIRECTORY_MODE: u32 = 0o755;

#[test]
fn binary_refuses_an_existing_runtime_directory_that_grants_access_to_group_and_other_runtime_directory_is_private_or_refused()
 {
    let root = common::scratch_root(SCRATCH_PREFIX, "runtime_directory_0755").unwrap();
    let runtime = runtime_directory_of(&root).unwrap();
    std::fs::create_dir_all(&runtime).unwrap();
    std::fs::set_permissions(
        &runtime,
        Permissions::from_mode(GROUP_OTHER_READABLE_DIRECTORY_MODE),
    )
    .unwrap();

    let listed = run_binary(&root, &beside_the_keeper("show-peers", &[NO_DEBUG])).unwrap();

    assert_eq!(listed.status.code(), Some(1), "{}", stderr_text(&listed));
    assert_eq!(listed.stdout, Vec::<u8>::new());
    let path = runtime.display();
    assert_eq!(
        stderr_text(&listed),
        format!(
            "cannot create {path}: {path} already exists and is mode 0755, which grants access to group or other; it must be a directory of yours with no access for group or other: run `chmod 700 '{path}'`\n"
        )
    );
    assert_eq!(
        mode_of(&runtime).unwrap(),
        GROUP_OTHER_READABLE_DIRECTORY_MODE
    );
}

#[test]
fn binary_refuses_a_symbolic_link_in_place_of_the_runtime_directory_runtime_directory_is_private_or_refused()
 {
    let root = common::scratch_root(SCRATCH_PREFIX, "runtime_directory_link").unwrap();
    let runtime = runtime_directory_of(&root).unwrap();
    let target = root.join("elsewhere");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::set_permissions(&target, Permissions::from_mode(PRIVATE_DIRECTORY_MODE)).unwrap();
    std::fs::create_dir_all(runtime.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&target, &runtime).unwrap();

    let listed = run_binary(&root, &beside_the_keeper("show-peers", &[NO_DEBUG])).unwrap();

    assert_eq!(listed.status.code(), Some(1), "{}", stderr_text(&listed));
    assert_eq!(listed.stdout, Vec::<u8>::new());
    let path = runtime.display();
    assert_eq!(
        stderr_text(&listed),
        format!(
            "cannot create {path}: {path} already exists and is a symbolic link; it must be a directory of yours with no access for group or other\n"
        )
    );
}

const READ_SEARCH_ONLY_DIRECTORY_MODE: u32 = 0o500;
/// The operating system's number for a process that has no descriptor left to open one more file.
const TOO_MANY_OPEN_FILES_ERROR_NUMBER: i32 = 24;
/// The descriptor limit that leaves the three standard streams open and one descriptor free, where a pipe needs two.
const NO_ROOM_FOR_A_PIPE: &str = "4";
/// Closes the descriptors a test runner may leave open, such as the heavy gate's lock, which a process under so low a limit aborts on.
const CLOSE_INHERITED_DESCRIPTORS: &str = "exec 3>&- 4>&- 5>&- 6>&- 7>&- 8>&- 9>&-";

#[test]
fn binary_refuses_to_start_when_it_cannot_make_a_pipe_to_learn_its_user_runtime_directory_is_private_or_refused()
 {
    let root = common::scratch_root(SCRATCH_PREFIX, "no_descriptor_for_a_pipe").unwrap();

    let listed = program_under(&root, "sh")
        .args([
            "-c",
            &format!(
                "{CLOSE_INHERITED_DESCRIPTORS}; ulimit -n {NO_ROOM_FOR_A_PIPE}; exec \"$0\" \"$@\""
            ),
            BINARY,
        ])
        .args(beside_the_keeper("show-peers", &[NO_DEBUG]))
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();

    assert_eq!(listed.status.code(), Some(1), "{}", stderr_text(&listed));
    assert_eq!(listed.stdout, Vec::<u8>::new());
    assert_eq!(
        stderr_text(&listed),
        format!(
            "cannot learn the user this process runs as: it could not make a pipe: {}\n",
            std::io::Error::from_raw_os_error(TOO_MANY_OPEN_FILES_ERROR_NUMBER)
        )
    );
}

fn run_binary_with_temporary_directory(
    root: &Path,
    temporary_directory: &Path,
    arguments: &[impl AsRef<OsStr>],
) -> io::Result<Output> {
    binary(root)
        .args(arguments)
        .env("TMPDIR", temporary_directory)
        .output_within(COMMAND_ENDS_WITHIN)
}

#[test]
fn binary_starts_over_existing_private_directories_when_the_temporary_directory_is_missing_runtime_directory_is_private_or_refused()
 {
    let root = common::scratch_root(SCRATCH_PREFIX, "temporary_directory_missing").unwrap();
    let first = run_binary(&root, &beside_the_keeper("show-peers", &[NO_DEBUG])).unwrap();
    assert_eq!(first.status.code(), Some(0), "{}", stderr_text(&first));

    let listed = run_binary_with_temporary_directory(
        &root,
        &root.join("no-such-temporary-directory"),
        &beside_the_keeper("show-peers", &[NO_DEBUG]),
    )
    .unwrap();

    assert_eq!(listed.status.code(), Some(0), "{}", stderr_text(&listed));
    assert_eq!(stderr_text(&listed), "");
}

#[test]
fn binary_starts_over_existing_private_directories_when_the_temporary_directory_is_not_writable_runtime_directory_is_private_or_refused()
 {
    let root = common::scratch_root(SCRATCH_PREFIX, "temporary_directory_0500").unwrap();
    let first = run_binary(&root, &beside_the_keeper("show-peers", &[NO_DEBUG])).unwrap();
    assert_eq!(first.status.code(), Some(0), "{}", stderr_text(&first));
    let temporary_directory = root.join("read-only-temporary-directory");
    std::fs::create_dir(&temporary_directory).unwrap();
    std::fs::set_permissions(
        &temporary_directory,
        Permissions::from_mode(READ_SEARCH_ONLY_DIRECTORY_MODE),
    )
    .unwrap();

    let listed = run_binary_with_temporary_directory(
        &root,
        &temporary_directory,
        &beside_the_keeper("show-peers", &[NO_DEBUG]),
    )
    .unwrap();

    assert_eq!(listed.status.code(), Some(0), "{}", stderr_text(&listed));
    assert_eq!(stderr_text(&listed), "");
}
