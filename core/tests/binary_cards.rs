use std::ffi::OsStr;
use std::fs::Permissions;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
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
#[path = "common/killed_with_all_it_started.rs"]
mod killed_with_all_it_started;
#[cfg(test)]
#[path = "common/old_lines_of_the_guide.rs"]
mod old_lines_of_the_guide;
#[path = "common/real_keeper.rs"]
mod real_keeper;
#[path = "common/remove_scratch.rs"]
mod remove_scratch;
#[cfg(test)]
#[path = "common/runtime_directory.rs"]
mod runtime_directory;
#[path = "common/words_near_a_secret.rs"]
mod words_near_a_secret;
use runtime_directory::runtime_directory_beneath;

use bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound, wait_with_output_within};
use common::this_process_directory;
use files_under_a_root::{
    RUNTIME_DIRECTORY, beside_the_keeper, binary, create_network, program_under, type_to_the_keeper,
};
use killed_with_all_it_started::LeftByAKill;
use old_lines_of_the_guide::old_lines_of_the_guide;
use words_near_a_secret::{HOST_LINE, NOT_SHOWN, WORDS_NEAR_A_SECRET};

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

/// One argument as a person types it, a flag beside its value or joined to it.
type Words = &'static [&'static str];

/// A line that a person typed to estafette 0.6.0, after the program's name, and the command of the keeper that it is answered with now.
type TypedBefore = (Words, &'static str);

const CARDS_FLAG_FORMS: &[Words] = &[&["--cards-dir", "/srv/cards"], &["--cards-dir=/srv/cards"]];

const HELP_FLAGS: &[Words] = &[&["--help"], &["-h"]];

/// An argument at its place after a command: as it is typed, as it is told again, and what stands for it where it was not typed.
struct Place {
    typed: Words,
    told: &'static str,
    missing: &'static str,
}

const A_NETWORK: Place = Place {
    typed: &[NETWORK],
    told: NETWORK,
    missing: "'<network>'",
};

const A_HOST_LINE: Place = Place {
    typed: &[HOST_LINE],
    told: HOST_LINE,
    missing: "'<host address line>'",
};

/// A command that the keeper has taken, with every argument that it took in 0.6.0.
struct TakenByTheKeeper {
    command: &'static str,
    of_the_keeper: &'static str,
    places: &'static [Place],
    /// Whether it took the flag for the cards, and its first argument is told to the keeper by a variable as they are.
    works_with_cards: bool,
}

const TAKEN_BY_THE_KEEPER: [TakenByTheKeeper; 10] = [
    TakenByTheKeeper {
        command: "create-card",
        of_the_keeper: "create",
        places: &[
            A_NETWORK,
            Place {
                typed: &["anna"],
                told: "anna",
                missing: "'<name>'",
            },
        ],
        works_with_cards: true,
    },
    TakenByTheKeeper {
        command: "list-cards",
        of_the_keeper: "list",
        places: &[A_NETWORK],
        works_with_cards: true,
    },
    TakenByTheKeeper {
        command: "network",
        of_the_keeper: "network --help",
        places: &[],
        works_with_cards: false,
    },
    TakenByTheKeeper {
        command: "network create",
        of_the_keeper: "network create",
        places: &[A_NETWORK],
        works_with_cards: false,
    },
    TakenByTheKeeper {
        command: "network join",
        of_the_keeper: "network join",
        places: &[Place {
            typed: &["estafette-invite-1:00112233445566778899"],
            told: "'<invitation>'",
            missing: "'<invitation>'",
        }],
        works_with_cards: false,
    },
    TakenByTheKeeper {
        command: "network add-host",
        of_the_keeper: "network add-host",
        places: &[A_NETWORK, A_HOST_LINE],
        works_with_cards: false,
    },
    TakenByTheKeeper {
        command: "network show-invitation",
        of_the_keeper: "network show-invitation",
        places: &[A_NETWORK],
        works_with_cards: false,
    },
    TakenByTheKeeper {
        command: "network show-owner-key",
        of_the_keeper: "network show-owner-key",
        places: &[A_NETWORK],
        works_with_cards: false,
    },
    TakenByTheKeeper {
        command: "network prepare-host",
        of_the_keeper: "network prepare-host",
        places: &[
            A_NETWORK,
            Place {
                typed: &["relay.example"],
                told: "relay.example",
                missing: "'<domain>'",
            },
        ],
        works_with_cards: false,
    },
    TakenByTheKeeper {
        command: "network certify",
        of_the_keeper: "network certify",
        places: &[A_NETWORK, A_HOST_LINE],
        works_with_cards: false,
    },
];

/// The line with the option before each of its arguments and after the last.
fn with_the_option_at_each_place(
    line: &[Words],
    option: Words,
) -> impl Iterator<Item = Vec<Words>> {
    (0..=line.len()).map(move |place| {
        let (before, after) = line.split_at(place);
        [before, &[option], after].concat()
    })
}

/// The line without any of the options, then with each of them at each of its places, and whether it has one.
fn with_and_without(line: &[Words], options: &[Words]) -> Vec<(Vec<Words>, bool)> {
    std::iter::once((line.to_vec(), false))
        .chain(options.iter().flat_map(|option| {
            with_the_option_at_each_place(line, option).map(|line| (line, true))
        }))
        .collect()
}

impl TakenByTheKeeper {
    /// The keeper's command for a line with so many of the arguments typed, with the flag for the cards or without it, and asking for help or not.
    fn answer(&self, typed: usize, names_cards: bool, asks_for_help: bool) -> String {
        let mut told = self.places.iter().enumerate().filter_map(|(at, place)| {
            if at < typed {
                Some(place.told)
            } else {
                (!asks_for_help).then_some(place.missing)
            }
        });
        let network = self.works_with_cards.then(|| told.next()).flatten();
        network
            .map(|network| format!("ESTAFETTE_NETWORK={network}"))
            .into_iter()
            .chain(names_cards.then(|| "ESTAFETTE_CARDS_DIR=/srv/cards".to_owned()))
            .chain([format!("estafette-keeper {}", self.of_the_keeper)])
            .chain(told.map(str::to_owned))
            .chain((asks_for_help && !self.places.is_empty()).then(|| "--help".to_owned()))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Each line of the command: every argument present and absent, the flag for the cards and the one for help in each of their forms at each place.
    fn lines(&self) -> Vec<(Vec<&'static str>, String)> {
        let cards: &[Words] = if self.works_with_cards {
            CARDS_FLAG_FORMS
        } else {
            &[]
        };
        let mut lines = Vec::new();
        for typed in 0..=self.places.len() {
            let words: Vec<Words> = self.places.iter().take(typed).map(|at| at.typed).collect();
            for (line, names_cards) in with_and_without(&words, cards) {
                for (line, asks_for_help) in with_and_without(&line, HELP_FLAGS) {
                    let answer = self.answer(typed, names_cards, asks_for_help);
                    lines.push((
                        self.command.split(' ').chain(line.concat()).collect(),
                        answer,
                    ));
                }
            }
        }
        lines
    }
}

/// What standard error says of a run that ended by a usage error, with nothing on standard output.
#[track_caller]
fn sentence_of_the_refusal(refused: &Output) -> String {
    assert_eq!(refused.status.code(), Some(USAGE_ERROR_CODE));
    assert_eq!(refused.stdout, Vec::<u8>::new());
    stderr_text(refused)
}

#[test]
fn binary_answers_each_command_that_the_keeper_has_taken_with_every_word_typed_of_the_program_keeps_no_identity_file_point_8()
 {
    let root = common::scratch_root(SCRATCH_PREFIX, "taken_by_the_keeper").unwrap();
    for taken in TAKEN_BY_THE_KEEPER {
        for (typed, of_the_keeper) in taken.lines() {
            let refused = run_binary(&root, &typed).unwrap();

            assert_eq!(
                sentence_of_the_refusal(&refused),
                format!(
                    "`estafette {}` is a command of the keeper now: `{of_the_keeper}`\n",
                    taken.command
                ),
                "{typed:?}"
            );
        }
        let words: Vec<&str> = taken.command.split(' ').collect();
        let bare = run_binary(&root, &words).unwrap();
        let help_asked = run_binary(&root, &[&["help"], &*words].concat()).unwrap();
        assert_eq!(help_asked, bare, "{}", taken.command);
    }
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
    let help = run_binary(&root, &["--help"]).unwrap();
    let listed = String::from_utf8(help.stdout).unwrap();
    let still_listed: Vec<&str> = commands_listed_in(&listed)
        .filter(|command| {
            TAKEN_BY_THE_KEEPER
                .iter()
                .any(|taken| taken.command == *command)
        })
        .collect();
    assert_eq!(still_listed, Vec::<&str>::new());
}

/// An option of `estafette mcp` in each form that is typed, with the words by which that form is told again.
type OptionForms = &'static [(Words, &'static str)];

/// Every option that `estafette mcp` had in 0.6.0 beside the flag for the cards, in the order in which its help lists them.
const OPTIONS_OF_MCP: [OptionForms; 7] = [
    &[
        (&["--udp-port", "4242"], "--udp-port 4242"),
        (&["--udp-port=4242"], "--udp-port 4242"),
    ],
    &[
        (
            &["--announce", "203.0.113.7:4242"],
            "--announce 203.0.113.7:4242",
        ),
        (
            &["--announce=203.0.113.7:4242"],
            "--announce 203.0.113.7:4242",
        ),
        (
            &[
                "--announce",
                "203.0.113.7:4242",
                "--announce",
                "203.0.113.8:4242",
            ],
            "--announce 203.0.113.7:4242 --announce 203.0.113.8:4242",
        ),
    ],
    &[
        (&["--name", "anna"], "--name anna"),
        (&["--name=anna"], "--name anna"),
    ],
    &[
        (&["--card", "/srv/anna.card.md"], "--card /srv/anna.card.md"),
        (&["--card=/srv/anna.card.md"], "--card /srv/anna.card.md"),
    ],
    &[(&["--debug"], "--debug")],
    &[(&["--no-debug"], "--no-debug")],
    &[(&["--help"], "--help"), (&["-h"], "--help")],
];

/// What went of `estafette mcp`, in one line that a person typed: a network's name, the flag for the cards, or both.
struct WentOfMcp {
    typed: Vec<Words>,
    went: &'static str,
    settings: &'static str,
}

impl WentOfMcp {
    /// Each such line without another option, the flag for the cards in both its forms, before the name and after it.
    fn each() -> Vec<Self> {
        let network: Words = &[NETWORK];
        let of_the_cards = CARDS_FLAG_FORMS.iter().flat_map(|&cards| {
            let both = [vec![network, cards], vec![cards, network]];
            both.into_iter()
                .map(|typed| Self {
                    typed,
                    went: "a network's name or `--cards-dir`",
                    settings: "ESTAFETTE_NETWORK=acme ESTAFETTE_CARDS_DIR=/srv/cards",
                })
                .chain([Self {
                    typed: vec![cards],
                    went: "`--cards-dir`",
                    settings: "ESTAFETTE_CARDS_DIR=/srv/cards",
                }])
        });
        of_the_cards
            .chain([Self {
                typed: vec![network],
                went: "a network's name",
                settings: "ESTAFETTE_NETWORK=acme",
            }])
            .collect()
    }

    /// The sentence on what went, with the keeper's command and the options as they are told again.
    fn sentence(&self, options: &[&str]) -> String {
        let command = [&[self.settings, "estafette-keeper run mcp"], options]
            .concat()
            .join(" ");
        format!(
            "no command of `estafette` takes {} any more, the keeper is told by a variable: `{command}`\n",
            self.went
        )
    }
}

/// Every choice among the options of `estafette mcp`, each in its first form, but those that both ask for a trace and refuse one.
fn choices_among_the_options() -> impl Iterator<Item = Vec<(Words, &'static str)>> {
    (0..1_u32 << OPTIONS_OF_MCP.len())
        .map(|chosen| {
            OPTIONS_OF_MCP
                .iter()
                .enumerate()
                .filter(|(at, _)| chosen >> at & 1 == 1)
                .filter_map(|(_, forms)| forms.first().copied())
                .collect::<Vec<_>>()
        })
        .filter(|options| {
            let has = |flag| options.iter().any(|(_, told)| *told == flag);
            !(has("--debug") && has("--no-debug"))
        })
}

#[test]
fn binary_answers_a_networks_name_and_the_flag_for_the_cards_after_mcp_with_every_word_typed_wherever_an_option_stands_of_the_program_keeps_no_identity_file_point_8()
 {
    let root = common::scratch_root(SCRATCH_PREFIX, "network_after_mcp").unwrap();
    let run = |typed: &[Words]| run_binary(&root, &[&["mcp"], &*typed.concat()].concat()).unwrap();
    for went in WentOfMcp::each() {
        for options in choices_among_the_options() {
            let (typed, told): (Vec<Words>, Vec<&str>) = options.into_iter().unzip();
            let line = [&*went.typed, &typed].concat();
            assert_eq!(
                sentence_of_the_refusal(&run(&line)),
                went.sentence(&told),
                "{line:?}"
            );
        }
        for &(option, told) in OPTIONS_OF_MCP.into_iter().flatten() {
            for line in with_the_option_at_each_place(&went.typed, option) {
                let told_now = run(&line);
                if HELP_FLAGS.contains(&line[0]) {
                    assert_eq!(told_now, run(&line[..1]), "{line:?}");
                    assert!(told_now.status.success(), "{line:?}");
                } else {
                    assert_eq!(
                        sentence_of_the_refusal(&told_now),
                        went.sentence(&[told]),
                        "{line:?}"
                    );
                }
            }
        }
    }
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
}

/// The keeper's command in the sentence that an old line is answered with, none in another sentence.
fn keepers_command_in(sentence: &str) -> Option<&str> {
    let (_, command) = sentence.rsplit_once(": `")?;
    command.strip_suffix("`\n")
}

/// Lines with a word that is told as a shell takes it, and one of each command beside `mcp` that took a network's name.
const WORDS_FOR_A_SHELL: &[TypedBefore] = &[
    (
        &["mcp", "acme", "--keeper", "/usr/bin/estafette-keeper"],
        "ESTAFETTE_NETWORK=acme estafette-keeper run mcp",
    ),
    (
        &["mcp", "acme", "--card", "/srv/my card.md"],
        "ESTAFETTE_NETWORK=acme estafette-keeper run mcp --card '/srv/my card.md'",
    ),
    (
        &["doctor", "acme"],
        "ESTAFETTE_NETWORK=acme estafette-keeper doctor",
    ),
    (
        &["doctor", "acme", "--cards-dir", "/srv/cards", "--help"],
        "ESTAFETTE_NETWORK=acme ESTAFETTE_CARDS_DIR=/srv/cards estafette-keeper doctor --help",
    ),
    (
        &["doctor", "acme", "--debug"],
        "ESTAFETTE_NETWORK=acme estafette-keeper doctor",
    ),
    (
        &["doctor", "acme", "--no-debug", "--debug"],
        "ESTAFETTE_NETWORK=acme estafette-keeper doctor",
    ),
    (
        &["doctor", "acme", "--debug", "--no-debug"],
        "ESTAFETTE_NETWORK=acme estafette-keeper run doctor --no-debug",
    ),
    (
        &["show-peers", "acme"],
        "ESTAFETTE_NETWORK=acme estafette-keeper run show-peers",
    ),
    (
        &["tail", "acme"],
        "ESTAFETTE_NETWORK=acme estafette-keeper run tail",
    ),
    (
        &["test-send", "acme", "ben", "it's here"],
        r"ESTAFETTE_NETWORK=acme estafette-keeper run test-send ben 'it'\''s here'",
    ),
    (
        &["test-send", "acme", "ben", ""],
        "ESTAFETTE_NETWORK=acme estafette-keeper run test-send ben ''",
    ),
    (
        &["test-send", "acme", "ben", "--", "-hello"],
        "ESTAFETTE_NETWORK=acme estafette-keeper run test-send -- ben -hello",
    ),
    (
        &["test-send", "--", "acme", "ben", "-hello"],
        "ESTAFETTE_NETWORK=acme estafette-keeper run test-send -- ben -hello",
    ),
    (
        &["test-send", "acme", "ben", "two\nlines"],
        "ESTAFETTE_NETWORK=acme estafette-keeper run test-send ben '<body>'",
    ),
    (
        &["test-send", "acme", "ben", "turned \u{202e}around"],
        "ESTAFETTE_NETWORK=acme estafette-keeper run test-send ben '<body>'",
    ),
    #[cfg(feature = "relay")]
    (
        &["run-infrastructure", "acme", "0.0.0.0", "relay.example"],
        "ESTAFETTE_NETWORK=acme estafette-keeper run run-infrastructure 0.0.0.0 relay.example",
    ),
    #[cfg(feature = "relay")]
    (
        &[
            "run-infrastructure",
            "acme",
            "--behind-proxy",
            "http",
            "0.0.0.0",
            "relay.example",
        ],
        "ESTAFETTE_NETWORK=acme estafette-keeper run run-infrastructure --behind-proxy http 0.0.0.0 relay.example",
    ),
];

#[test]
fn binary_gives_a_word_of_an_old_line_again_as_a_shell_takes_it_of_the_program_keeps_no_identity_file_point_8()
 {
    let root = common::scratch_root(SCRATCH_PREFIX, "words_for_a_shell").unwrap();
    for (typed, of_the_keeper) in WORDS_FOR_A_SHELL {
        let sentence = sentence_of_the_refusal(&run_binary(&root, typed).unwrap());

        assert_eq!(
            keepers_command_in(&sentence),
            Some(*of_the_keeper),
            "{typed:?}"
        );
    }
}

/// A keeper that tells the network, `local` where none is named, the directory of the cards and the words it was started with.
const KEEPER_THAT_TELLS_WHAT_IT_IS_ASKED: &str = "#!/bin/sh\nprintf '<%s>' \"${ESTAFETTE_NETWORK:-local}\" \"${ESTAFETTE_CARDS_DIR:-}\" \"$@\"\n";

const OWNERS_PROGRAM_MODE: u32 = 0o700;

/// Makes the directory of a search path that holds the program under test and a keeper that tells what it is asked.
fn programs_that_a_person_types(root: &Path) -> io::Result<PathBuf> {
    let programs = root.join("bin");
    std::fs::create_dir(&programs)?;
    symlink(BINARY, programs.join("estafette"))?;
    let keeper = programs.join("estafette-keeper");
    std::fs::write(&keeper, KEEPER_THAT_TELLS_WHAT_IT_IS_ASKED)?;
    std::fs::set_permissions(&keeper, Permissions::from_mode(OWNERS_PROGRAM_MODE))?;
    Ok(programs)
}

#[test]
fn binary_answers_each_old_line_of_the_guide_with_the_command_that_the_guide_has_typed_in_its_place_of_a_host_is_given_up_decision_5()
 {
    let root = common::scratch_root(SCRATCH_PREFIX, "old_lines_of_the_guide").unwrap();
    let programs = programs_that_a_person_types(&root).unwrap();
    let typed_in_a_shell = |line: &str| {
        program_under(&root, "/bin/sh")
            .args(["-c", line])
            .env("HOME", &root)
            .env("PATH", &programs)
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap()
    };
    let asked_of_the_keeper = |command: &str| {
        let asked = typed_in_a_shell(command);
        require_success(&asked).unwrap();
        String::from_utf8(asked.stdout).unwrap()
    };

    for line in old_lines_of_the_guide() {
        let sentence = sentence_of_the_refusal(&typed_in_a_shell(line.before));
        let answered = keepers_command_in(&sentence).unwrap();

        assert_eq!(
            asked_of_the_keeper(answered),
            asked_of_the_keeper(line.now),
            "{}: {sentence}",
            line.before
        );
    }
}

#[test]
fn binary_answers_the_flag_for_the_cards_without_a_directory_by_what_stands_for_each_word_of_the_program_keeps_no_identity_file_point_8()
 {
    let root = common::scratch_root(SCRATCH_PREFIX, "no_directory").unwrap();

    let refused = run_binary(&root, &["test-send", "ben", "--cards-dir"]).unwrap();

    assert_eq!(
        sentence_of_the_refusal(&refused),
        "no command of `estafette` takes `--cards-dir` any more, the keeper is told by a variable: `ESTAFETTE_CARDS_DIR='<directory>' estafette-keeper run test-send '<name>' '<body>'`\n"
    );
}

/// The first line of what the program says as it refuses what was typed.
fn first_line_told(root: &Path, typed: &[&str]) -> io::Result<String> {
    let told = sentence_of_the_refusal(&run_binary(root, typed)?);
    Ok(told.lines().take(1).collect())
}

#[test]
fn binary_repeats_no_word_that_may_be_a_secret_whoever_answers_the_line_of_the_program_keeps_no_identity_file_point_8()
 {
    let root = common::scratch_root(SCRATCH_PREFIX, "words_near_a_secret").unwrap();
    let mut told = Vec::new();
    let mut expected = Vec::new();
    for word in WORDS_NEAR_A_SECRET {
        told.extend([
            first_line_told(&root, &["create-card", NETWORK, word.typed]).unwrap(),
            first_line_told(&root, &["mcp", word.typed]).unwrap(),
        ]);
        expected.extend([
            format!(
                "`estafette create-card` is a command of the keeper now: `ESTAFETTE_NETWORK=acme estafette-keeper create {}`",
                word.told_or("'<name>'")
            ),
            format!(
                "error: unexpected argument '{}' found",
                word.told_or(NOT_SHOWN)
            ),
        ]);
    }

    assert_eq!(told, expected);
}

/// Lines with a word that may hold a secret within other text or as a path, or that comes near to it.
const TEXTS_NEAR_A_SECRET: &[TypedBefore] = &[
    (
        &["mcp", "acme", "--cards-dir", "estafette-key-1:0011"],
        "ESTAFETTE_NETWORK=acme ESTAFETTE_CARDS_DIR='<directory>' estafette-keeper run mcp",
    ),
    (
        &["test-send", "acme", "ben", "keep 0123456789ab for me"],
        "ESTAFETTE_NETWORK=acme estafette-keeper run test-send ben '<body>'",
    ),
    (
        &["mcp", "acme", "--cards-dir", "/srv/0123456789ab/cards"],
        "ESTAFETTE_NETWORK=acme ESTAFETTE_CARDS_DIR='<directory>' estafette-keeper run mcp",
    ),
    (
        &["mcp", "acme", "--cards-dir", "/srv/0123456789a/cards"],
        "ESTAFETTE_NETWORK=acme ESTAFETTE_CARDS_DIR=/srv/0123456789a/cards estafette-keeper run mcp",
    ),
];

#[test]
fn binary_hides_a_text_or_a_path_of_an_old_line_that_may_hold_a_secret_of_the_program_keeps_no_identity_file_point_8()
 {
    let root = common::scratch_root(SCRATCH_PREFIX, "texts_near_a_secret").unwrap();
    for (typed, of_the_keeper) in TEXTS_NEAR_A_SECRET {
        let sentence = sentence_of_the_refusal(&run_binary(&root, typed).unwrap());

        assert_eq!(
            keepers_command_in(&sentence),
            Some(*of_the_keeper),
            "{typed:?}"
        );
    }
}

#[test]
fn binary_gives_a_host_line_again_whole_and_hides_one_cut_short_of_the_program_keeps_no_identity_file_point_8()
 {
    let root = common::scratch_root(SCRATCH_PREFIX, "a_host_line").unwrap();
    let whole = format!("estafette-keeper network certify acme {HOST_LINE}");
    let cut_short = HOST_LINE.strip_suffix('f').unwrap();
    for (line, of_the_keeper) in [
        (HOST_LINE, &*whole),
        (
            cut_short,
            "estafette-keeper network certify acme '<host address line>'",
        ),
    ] {
        let refused = run_binary(&root, &["network", "certify", NETWORK, line]).unwrap();

        assert_eq!(
            keepers_command_in(&sentence_of_the_refusal(&refused)),
            Some(of_the_keeper),
            "{line}"
        );
    }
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
        (&["mcp", NETWORK, "ben"], "unexpected argument 'acme' found"),
        (
            &["mcp", "--udp-port", "none"],
            "invalid value 'none' for '--udp-port <PORT>'",
        ),
        (
            &["test-send", "--cards"],
            "unexpected argument '--cards' found",
        ),
        (
            &["test-send", "ben"],
            "required arguments were not provided",
        ),
        #[cfg(feature = "relay")]
        (
            &["run-infrastructure", "localhost", "relay.example"],
            "invalid value 'localhost' for '<BIND_ADDRESS>'",
        ),
        #[cfg(feature = "relay")]
        (
            &[
                "run-infrastructure",
                "--behind-proxy",
                "http",
                "0.0.0.0",
                "relay.example",
            ],
            "invalid value 'http' for '--behind-proxy <PORT>'",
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
    let runtime = runtime_directory_beneath(&root.join(RUNTIME_DIRECTORY));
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
    let runtime = runtime_directory_beneath(&root.join(RUNTIME_DIRECTORY));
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
