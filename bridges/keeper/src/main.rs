//! The program that keeps the networks, the members' keys and the cards of the members met on this machine and hands them out by verbs.

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Stdin, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::SystemTime;

use clap::error::ErrorKind;
use clap::{CommandFactory, Parser, Subcommand};
use estafette::argument_shown::refusal_without_secrets;
use estafette::cli::keeper::CommandOfAKeeper;
use estafette::clock::RuntimeClock;
use estafette::crypto::KEY_LEN;
use estafette::dirs::{DirectoryFilesystem, OperatingSystemFilesystem};
use estafette::event::ExitStatus;
use estafette::handle::LOCAL_NETWORK;
use estafette::keeper::{HELD_STATUS, REFUSED_STATUS};
use estafette::mcp::handle_given_as;
use estafette::program::{ESTAFETTE, KEEPER};
use estafette_private_entry::{
    forbid_core_dumps, refuse_unsafe_standing_directory, write_atomically,
};
use estafette_trace::{
    INVITATION_VARIABLE, Variable, network_named_by_the_variable, process_variable,
    require_no_misplaced_secret_line,
};
use iroh::SecretKey;
use tokio::runtime::Builder;

use crate::free_directory::Locking;
use crate::host_answers::hosts_that_answer;
use crate::kept_directories::{KeeperFilesystem, KeptDirectories};
use crate::kept_here::NetworkNamed;
use crate::network_commands::{
    JudgedCommand, MachineAtHand, NetworkCommand, NetworkCommandError, directories_of_typed,
    run_typed,
};
use crate::network_file::UnixSeconds;
use crate::place::WITHOUT_A_DATA_BASE;
use crate::refusal::{Reader, Refusal, STREAM_BROKEN};
use crate::run::{CommandTyped, NotRun, ProgramsHere, commands_of_a_keeper};
use crate::verbs::{Answered, Errand, Machine, Verb, Work, answer};

#[cfg(test)]
use estafette::clock;

mod card;
mod card_files;
#[expect(
    clippy::disallowed_methods,
    reason = "it tries whether a card can be made by making one"
)]
mod card_trial;
#[expect(
    clippy::disallowed_methods,
    reason = "it reads the cards kept here and makes a member"
)]
mod cards;
#[cfg(test)]
#[path = "../../../core/tests/common/child_spawns.rs"]
mod child_spawns;
mod disk_look;
#[expect(
    clippy::disallowed_methods,
    reason = "it looks at the mode of a key file"
)]
mod doctor;
#[cfg(test)]
#[path = "../../../core/tests/common/fifo_with_no_writer.rs"]
mod fifo_with_no_writer;
mod free_directory;
#[cfg(test)]
#[path = "../../../core/tests/common/fresh_directory.rs"]
mod fresh_directory;
#[cfg(test)]
#[path = "../../../core/tests/common/fresh_root_for_a_socket.rs"]
mod fresh_root_for_a_socket;
mod handed;
mod host_answers;
#[expect(
    clippy::disallowed_methods,
    reason = "it reads whether a directory stands in the way"
)]
mod in_the_way;
mod invited;
#[expect(
    clippy::disallowed_methods,
    reason = "it makes a path whole by the directory where this process runs"
)]
mod kept_directories;
mod kept_here;
mod member_refused;
mod members;
mod met;
#[expect(
    clippy::disallowed_methods,
    reason = "it makes a network's files and lists the networks"
)]
mod network_commands;
#[expect(
    clippy::disallowed_methods,
    reason = "it writes a network's file under a lock on it, which it waits for"
)]
mod network_file;
mod place;
#[expect(
    clippy::disallowed_methods,
    reason = "it writes a new host into a network's file"
)]
mod prepare_host;
mod refusal;
#[expect(
    clippy::disallowed_methods,
    reason = "it writes a network's file without the host that is gone"
)]
mod remove_host;
#[cfg(test)]
#[path = "../../../core/tests/common/remove_scratch.rs"]
mod remove_scratch;
mod removed_hosts;
#[cfg(test)]
mod rerun_under_umask;
mod run;
#[cfg(test)]
#[path = "../../../core/tests/common/scratch_directory.rs"]
mod scratch_directory;
#[cfg(test)]
#[path = "../../../core/src/scratch_environment.rs"]
mod scratch_environment;
#[cfg(test)]
mod scratch_home;
#[cfg(test)]
#[path = "../../../core/src/scratch_removal.rs"]
mod scratch_removal;
#[cfg(test)]
#[path = "../../../core/src/secret_leak_forms.rs"]
mod secret_leak_forms;
#[cfg(test)]
#[path = "../../../core/src/seeded_draws.rs"]
mod seeded_draws;
#[expect(
    clippy::disallowed_methods,
    reason = "it makes, reads and locks the key beside a card"
)]
mod sidecar;
#[cfg(test)]
#[path = "../../../core/tests/common/standing_clock.rs"]
mod standing_clock;
#[cfg(test)]
#[path = "../../../core/tests/common/this_process_directory.rs"]
mod this_process_directory;
mod verbs;

/// How the program ends where its command line names no verb.
const NO_VERB_ASKED: u8 = 2;
/// The permission bits of a file that its owner, its group or everybody may start.
const EXECUTABLE_BITS: u32 = 0o111;
const NETWORK_WORD: &str = "network";
/// What the help of `network` says after its commands.
const WITHOUT_A_COMMAND: &str = "Without a command it prints a line `name = \"<network>\"`, which stands in no file, and then the text of the network's file, for a program that asks: that text holds the network's secret. Every command is for a person, who names the network as its argument.";

/// Keeps the networks, the members' keys and the cards of the members met on this machine for estafette, and hands them out by verbs
#[derive(Parser)]
#[command(name = KEEPER, version, after_help = shared_by_every_verb())]
struct KeeperArguments {
    #[command(subcommand)]
    asked: Asked,
}

/// What the command line asks for: a verb, or, after the word `network`, a command that a person types.
#[derive(Subcommand)]
enum Asked {
    #[command(flatten)]
    Verb(Verb),
    /// Print the network's name in a first line and then the text of its file, making the network `local` where none is here and none is named; with a command: create or join a network, add a host to it or take one out, print its invitation, or certify a host
    #[command(name = NETWORK_WORD, after_help = WITHOUT_A_COMMAND)]
    Network {
        #[command(subcommand)]
        typed: Option<NetworkCommand>,
    },
    /// Run a command of estafette that asks a keeper, and have it ask this one: the words are those typed after `estafette`, without the name of a network
    #[command(after_help = taking_a_keeper())]
    Run {
        /// The command and its own words
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        words: Vec<OsString>,
    },
}

/// What the help of `run` says of the commands that it takes and of how it ends.
fn taking_a_keeper() -> String {
    format!(
        "The commands: {}.\n\n`{name}` is looked for beside this program, then in the directories of {}. Streams, signals and exit status are those of the command; ends with {not_run} where it could not be started, and with {NO_VERB_ASKED} where the first word is none of the commands.",
        commands_of_a_keeper(),
        Variable::SearchPath,
        name = ESTAFETTE,
        not_run = u8::from(ExitStatus::Failure)
    )
}

/// What the help says of every verb: which network it works on and how it ends.
fn shared_by_every_verb() -> String {
    format!(
        "A person types `list`, `create`, `doctor`, `run`, and `network` with a command; the rest is what a program asks for.\n\nEvery verb works on the network that {variable} or the invitation in {invitation} names, else on `{LOCAL_NETWORK}`, else on the only one here. Where none is here and none is named, `network`, `create` and `new-key` make `{LOCAL_NETWORK}`, `keep-network` writes it from its text, and the others work on what is kept of `{LOCAL_NETWORK}`.\n\nA network that {variable} alone names must be here: `doctor` tells where it is not, and every other verb is refused. One that an invitation names need be here for `network` and `keep-network` alone, and no verb makes it.\n\nRefused with nothing written: an invitation that cannot be read, one to another network than {variable} names, one to a network that has the name of another one here, and several networks here of which none is named.\n\nEnds with 0 and the answer on standard output, with {HELD_STATUS} where a living session holds the key, with {REFUSED_STATUS} where the verb is refused for another cause, as where `keep-network` or `keep-cards` cannot read its text, and with {STREAM_BROKEN} where the answer cannot be written or the input breaks while a key is held; each but the first tells why in one sentence on standard error.\n\nEnds with {NO_VERB_ASKED} where the command line names no verb as it should. `doctor` ends with {check_failed} where a check fails, which its line on standard output tells. A command after `network` works on the network that its argument names, and ends with 0, with {failed} where it is refused, and with {misused} where an argument or a variable holds what does not belong there.",
        variable = Variable::Network,
        invitation = INVITATION_VARIABLE,
        failed = u8::from(ExitStatus::Failure),
        misused = u8::from(ExitStatus::UsageError),
        check_failed = u8::from(ExitStatus::DoctorFoundFailedCheck)
    )
}

/// Does what the command line asks for, or says on standard error why it does not.
fn main() -> ExitCode {
    forbid_core_dumps();
    let arguments: Vec<OsString> = std::env::args_os().collect();
    match KeeperArguments::try_parse_from(&arguments) {
        Ok(KeeperArguments { asked }) => match asked {
            Asked::Network {
                typed: Some(command),
            } => end_of_typed_network_command(&command, process_variable),
            Asked::Network { typed: None } => end_of_verb(&Reader::WhoeverHasItMended, |_input| {
                Ok(Errand::Work(Work::Network))
            }),
            Asked::Verb(verb) => end_of_verb(&verb.reader(), |input| verb.judged(input)),
            Asked::Run { words } => match CommandTyped::of(words) {
                Ok(typed) => end_of_run(&typed, process_variable),
                Err(refused) => end_without_a_verb(
                    &KeeperArguments::command().error(ErrorKind::InvalidValue, refused),
                    &arguments,
                ),
            },
        },
        Err(refusal) => end_without_a_verb(&refusal, &arguments),
    }
}

/// Answers the errand that is judged on this process's input, and ends as the answer did, a refusal being told to its reader.
fn end_of_verb(
    reader: &Reader,
    judged: impl FnOnce(&mut Stdin) -> Result<Errand, Refusal>,
) -> ExitCode {
    #[expect(
        clippy::disallowed_methods,
        reason = "the means is made here and handed in"
    )]
    let filesystem = OperatingSystemFilesystem::of_this_process().map_err(Refusal::ProcessUser);
    let disk = filesystem.as_ref().ok().copied();
    let answered = filesystem
        .and_then(|filesystem| answer_on_this_machine(judged, process_variable, filesystem));
    match answered {
        Ok(Answered::Whole) => ExitCode::SUCCESS,
        Ok(Answered::FilesChecked {
            status,
            a_network_is_settled,
        }) => {
            if a_network_is_settled {
                end_of_doctor(status, process_variable)
            } else {
                ExitCode::from(u8::from(status))
            }
        }
        Err(refusal) => {
            drop(writeln!(
                io::stderr(),
                "{}",
                refusal.told_to(reader, disk.as_ref())
            ));
            refusal.exit_code()
        }
    }
}

/// Runs the command that a person typed after `run`, which ends this program unless it cannot be started.
fn end_of_run(typed: &CommandTyped, environment: fn(Variable) -> Option<OsString>) -> ExitCode {
    let not_run = match programs_here(environment) {
        Ok(programs) => programs.run_in_this_programs_place(typed),
        Err(not_run) => not_run,
    };
    drop(writeln!(io::stderr(), "{not_run}"));
    ExitCode::from(u8::from(ExitStatus::Failure))
}

/// Runs the doctor of estafette once the files kept here were checked, and ends as it does, or, where a check of the files failed, as that did.
fn end_of_doctor(
    files_checked: ExitStatus,
    environment: fn(Variable) -> Option<OsString>,
) -> ExitCode {
    let doctor = CommandTyped::alone(CommandOfAKeeper::Doctor);
    match files_checked {
        ExitStatus::Success => end_of_run(&doctor, environment),
        ExitStatus::Failure | ExitStatus::UsageError | ExitStatus::DoctorFoundFailedCheck => {
            if let Err(not_run) = run_beside_this_program(&doctor, environment) {
                drop(writeln!(io::stderr(), "{not_run}"));
            }
            ExitCode::from(u8::from(files_checked))
        }
    }
}

/// Runs the command to its end beside this program, which passes on the signals it gets.
fn run_beside_this_program(
    typed: &CommandTyped,
    environment: fn(Variable) -> Option<OsString>,
) -> Result<(), NotRun> {
    let programs = programs_here(environment)?;
    Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(NotRun::not_looked_for)?
        .block_on(programs.run_beside_this_program(typed))
}

/// Where this program and those of the search path are.
fn programs_here(environment: fn(Variable) -> Option<OsString>) -> Result<ProgramsHere, NotRun> {
    #[expect(
        clippy::disallowed_methods,
        reason = "the path is found out here and handed in"
    )]
    let own = std::env::current_exe().map_err(NotRun::not_looked_for)?;
    Ok(ProgramsHere {
        own,
        searched: environment(Variable::SearchPath)
            .iter()
            .flat_map(std::env::split_paths)
            .filter(|directory| directory.is_absolute())
            .collect(),
        is_program,
    })
}

/// Whether a file that some user may start stands at the path.
fn is_program(path: &Path) -> bool {
    #[expect(
        clippy::disallowed_methods,
        reason = "this is a means that is handed in"
    )]
    let facts = std::fs::metadata(path);
    facts.is_ok_and(|facts| facts.is_file() && facts.permissions().mode() & EXECUTABLE_BITS != 0)
}

/// Runs the command that a person typed about a network, and ends with its status.
fn end_of_typed_network_command(
    command: &NetworkCommand,
    environment: fn(Variable) -> Option<OsString>,
) -> ExitCode {
    let ended = run_typed_network_command(command, environment);
    if let Err((refusal, _status)) = &ended {
        drop(writeln!(io::stderr(), "{refusal}"));
    }
    let status = ended.map_or_else(|(_refusal, status)| status, |()| ExitStatus::Success);
    ExitCode::from(u8::from(status))
}

/// Runs the command on this process's machine and streams, or says why it does not and with which status the process then ends.
fn run_typed_network_command(
    command: &NetworkCommand,
    environment: fn(Variable) -> Option<OsString>,
) -> Result<(), (String, ExitStatus)> {
    require_no_misplaced_secret_line(environment).map_err(|refused| {
        let refusal = Refusal::MisplacedSecretLine(refused);
        (refusal.to_string(), ExitStatus::UsageError)
    })?;
    #[expect(
        clippy::disallowed_methods,
        reason = "the means is made here and handed in"
    )]
    let filesystem = OperatingSystemFilesystem::of_this_process()
        .map_err(|unknown| (unknown.to_string(), ExitStatus::Failure))?;
    let refused = |refusal: NetworkCommandError| (refusal.to_string(), refusal.exit_status());
    let directories =
        directories_of_typed(environment, &MakingNoDirectory(filesystem)).map_err(refused)?;
    #[expect(
        clippy::disallowed_methods,
        reason = "the clock is read here and its reading handed in"
    )]
    let now = UnixSeconds::at(SystemTime::now());
    let judged = now
        .and_then(|now| {
            JudgedCommand::of(
                command,
                now,
                &directories,
                filesystem,
                locking_of_this_system(),
            )
        })
        .map_err(|refusal| (refusal.to_string(), ExitStatus::Failure))?;
    run_typed(
        judged,
        environment,
        MachineAtHand {
            directories: &directories,
            filesystem: &filesystem,
            fill_from_secure_source: fill_with_secure_random_bytes,
            who_answers: &|addresses| {
                hosts_that_answer(addresses, environment, fill_with_secure_random_bytes)
            },
        },
        &mut io::stdout(),
        &mut io::stderr(),
    )
    .map_err(refused)
}

/// Fills the bytes from the operating system's secure random source, by way of a fresh secret key.
fn fill_with_secure_random_bytes(bytes: &mut [u8; KEY_LEN]) {
    *bytes = SecretKey::generate().to_bytes();
}

/// Judges every word of the environment and of the errand, then answers on this process's streams.
fn answer_on_this_machine(
    judged: impl FnOnce(&mut Stdin) -> Result<Errand, Refusal>,
    environment: fn(Variable) -> Option<OsString>,
    filesystem: OperatingSystemFilesystem,
) -> Result<Answered, Refusal> {
    require_no_misplaced_secret_line(environment).map_err(Refusal::MisplacedSecretLine)?;
    let named_by_the_variable = network_named_by_the_variable(environment)
        .map(|named| handle_given_as(Variable::Network.name(), &named.to_string_lossy()))
        .transpose()
        .map_err(Refusal::NetworkMisnamed)?;
    let named = NetworkNamed::in_environment(named_by_the_variable, environment)?;
    let errand = judged(&mut io::stdin())?;
    let machine = this_machine(environment, filesystem, named)?;
    answer(
        &errand,
        &machine,
        &mut io::stdin(),
        &mut io::stdout(),
        &mut io::stderr(),
    )
}

/// Prints the help or the version that was asked for, or why the command line names no verb, which leaves out every argument where one may hold a secret.
fn end_without_a_verb(refusal: &clap::Error, arguments: &[OsString]) -> ExitCode {
    if !refusal.use_stderr() {
        drop(refusal.print());
        return ExitCode::SUCCESS;
    }
    match refusal_without_secrets(&refusal.render().to_string(), arguments) {
        Some(shown) => drop(write!(io::stderr(), "{shown}")),
        None => drop(refusal.print()),
    }
    ExitCode::from(NO_VERB_ASKED)
}

/// The filesystem of an errand that may be refused yet: a directory that stands is judged, and one that is missing is not made.
struct MakingNoDirectory(OperatingSystemFilesystem);

impl DirectoryFilesystem for MakingNoDirectory {
    fn create_private_directory(&self, path: &Path) -> io::Result<()> {
        #[expect(
            clippy::disallowed_methods,
            reason = "this filesystem is a means that is handed in"
        )]
        let looked_at = refuse_unsafe_standing_directory(self.0.user_id(), path);
        looked_at
    }

    fn user_id(&self) -> u32 {
        self.0.user_id()
    }
}

impl KeeperFilesystem for MakingNoDirectory {
    fn whole_path(&self, path: &Path) -> io::Result<PathBuf> {
        self.0.whole_path(path)
    }
}

/// The locks on directories as the operating system gives them.
fn locking_of_this_system() -> Locking {
    Locking {
        #[expect(
            clippy::disallowed_methods,
            reason = "the means is made here and handed in"
        )]
        open: |directory| File::open(directory),
        lock: File::lock,
    }
}

/// The machine as this process finds it, on which nothing is made yet.
fn this_machine(
    environment: fn(Variable) -> Option<OsString>,
    filesystem: OperatingSystemFilesystem,
    named: NetworkNamed,
) -> Result<Machine, Refusal> {
    Ok(Machine {
        filesystem,
        #[expect(
            clippy::disallowed_methods,
            reason = "the means is made here and handed in"
        )]
        open: |path| File::open(path),
        #[expect(
            clippy::disallowed_methods,
            reason = "the means is made here and handed in"
        )]
        replace_whole: write_atomically,
        locking: locking_of_this_system(),
        directories: KeptDirectories::establish_where_writable(
            environment,
            &MakingNoDirectory(filesystem),
            WITHOUT_A_DATA_BASE,
        )?,
        named,
        fill_seed: Arc::new(fill_with_secure_random_bytes),
        #[expect(
            clippy::disallowed_methods,
            reason = "the means is made here and handed in"
        )]
        wall_clock: SystemTime::now,
        clock: RuntimeClock,
        runtime: Builder::new_current_thread()
            .enable_time()
            .build()
            .map_err(Refusal::RuntimeNotStarted)?,
    })
}

#[cfg(test)]
mod tests {
    use estafette::crypto::NetworkSecret;
    use estafette::invite::render_invitation;
    use estafette::wire::{HostAddr, Invitation, Version, WirePublicKey, WireRelayUrl};

    use super::*;
    use crate::secret_leak_forms::{SECRET_DEBUG_CASES, text_forms_of};
    use crate::seeded_draws::Draws;

    /// The invitation to a network with one host whose secret is these bytes.
    fn invitation_with(secret: [u8; KEY_LEN]) -> String {
        let public_key =
            |byte| WirePublicKey::from(SecretKey::from_bytes(&[byte; KEY_LEN]).public());
        render_invitation(&Invitation {
            v: Version::CURRENT,
            network: "lab".to_owned(),
            secret: NetworkSecret::from_bytes(secret),
            owner: public_key(1),
            hosts: vec![HostAddr {
                v: Version::CURRENT,
                id: public_key(2),
                relay: WireRelayUrl::try_from("https://relay-one.example/".to_owned()).unwrap(),
            }],
        })
        .unwrap()
    }

    /// Spec 3.3: the `Debug` text of a parsed `network join` command line never carries the invitation's secret in any of its text forms.
    #[test]
    fn the_debug_text_of_a_parsed_network_join_command_line_never_carries_the_secret_spec_3_3() {
        for case in 0..SECRET_DEBUG_CASES {
            let mut draws = Draws::seeded(case);
            let secret_bytes: [u8; KEY_LEN] = std::array::from_fn(|_| draws.byte());
            let invitation_text = invitation_with(secret_bytes);

            let parsed =
                KeeperArguments::try_parse_from([KEEPER, NETWORK_WORD, "join", &invitation_text])
                    .unwrap();
            let Asked::Network {
                typed: Some(joining),
            } = parsed.asked
            else {
                panic!("network join parses as a command that a person types");
            };
            let debug_text = format!("{joining:?}");

            for form in text_forms_of(&secret_bytes) {
                assert!(!debug_text.contains(&form), "case {case}: {debug_text}");
            }
        }
    }
}
