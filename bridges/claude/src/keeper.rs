use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use estafette_trace::{
    HOME_VARIABLE, INVITATION_VARIABLE, KEY_VARIABLE, Variable, non_empty_variable,
};

use crate::child_command::command_without_what_is_withheld;
use crate::discover::BINARY_EXECUTABLE_NAME;

/// The file name of the program that keeps the networks and the members' keys.
pub const KEEPER_EXECUTABLE_NAME: &str = "estafette-keeper";
const INSTALLED_PROGRAMS_UNDER_HOME: &str = ".local/bin";
const VERSION_FLAG: &str = "--version";
/// What stands between a program's name and its version where it tells both.
const VERSION_SEPARATOR: char = ' ';
const DOCTOR_SUBCOMMAND: &str = "doctor";
/// The permission bits of a file that its owner, its group or everybody may start.
const EXECUTABLE_BITS: u32 = 0o111;

/// The keeper beside the `estafette` that the plugin starts, as a session needs it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum KeeperFound {
    /// None stands there, and the session was handed all that it cannot start without.
    NoneNeededToStart,
    /// No `estafette` stands where the plugin looks for one, and so no keeper beside it.
    NoProgramToStandBeside,
    /// None can be run at the path.
    NoneAt(PathBuf),
    /// One stands at the path and tells no version.
    Mute(PathBuf),
    Here {
        path: PathBuf,
        version: String,
    },
}

impl KeeperFound {
    /// The path of a keeper that tells its version, whichever it is.
    #[must_use]
    pub fn that_tells_its_version(&self) -> Option<&Path> {
        match self {
            Self::Here { path, .. } => Some(path),
            Self::NoneNeededToStart
            | Self::NoProgramToStandBeside
            | Self::NoneAt(_)
            | Self::Mute(_) => None,
        }
    }
}

/// How the doctor of a keeper ended.
#[derive(Debug)]
pub enum KeepersDoctorEnd {
    Passed,
    FoundAFault,
    NotStarted(io::Error),
}

/// The programs on this machine, looked at and run without the member's key, handed in from the entry.
pub trait Programs {
    /// Tells whether a program that some user may start stands at the path.
    fn can_be_run(&self, path: &Path) -> bool;
    /// Gives what the keeper at the path prints when asked for its version, unless it fails.
    fn version_line_of(&self, keeper: &Path) -> Option<String>;
    /// Runs the doctor of the keeper at the path on this process's output, on the network where one is named, and tells how it ended.
    fn run_doctor_of(&self, keeper: &Path, network: Option<&str>) -> KeepersDoctorEnd;
}

/// The operating system's programs.
pub struct SystemPrograms;

impl Programs for SystemPrograms {
    fn can_be_run(&self, path: &Path) -> bool {
        fs::metadata(path)
            .is_ok_and(|facts| facts.is_file() && facts.permissions().mode() & EXECUTABLE_BITS != 0)
    }

    fn version_line_of(&self, keeper: &Path) -> Option<String> {
        let told = command_without_what_is_withheld(keeper)
            .arg(VERSION_FLAG)
            .stdin(Stdio::null())
            .output()
            .ok()?;
        told.status
            .success()
            .then(|| String::from_utf8_lossy(&told.stdout).into_owned())
    }

    fn run_doctor_of(&self, keeper: &Path, network: Option<&str>) -> KeepersDoctorEnd {
        let ended = command_without_what_is_withheld(keeper)
            .envs(network.map(|name| (Variable::Network.name(), name)))
            .arg(DOCTOR_SUBCOMMAND)
            .stdin(Stdio::null())
            .status();
        match ended {
            Ok(status) if status.success() => KeepersDoctorEnd::Passed,
            Ok(_) => KeepersDoctorEnd::FoundAFault,
            Err(source) => KeepersDoctorEnd::NotStarted(source),
        }
    }
}

/// Finds the keeper beside the first `estafette` where the plugin looks for one, in the home directory's place for installed programs and then along the search path.
pub fn find_keeper(
    environment: &impl Fn(Variable) -> Option<OsString>,
    programs: &impl Programs,
) -> KeeperFound {
    match place_beside_the_program(environment, programs) {
        Some(path) if programs.can_be_run(&path) => {
            match programs
                .version_line_of(&path)
                .as_deref()
                .and_then(version_in)
            {
                Some(version) => KeeperFound::Here { path, version },
                None => KeeperFound::Mute(path),
            }
        }
        _ if hands_over_all_that_a_session_cannot_start_without(environment) => {
            KeeperFound::NoneNeededToStart
        }
        Some(path) => KeeperFound::NoneAt(path),
        None => KeeperFound::NoProgramToStandBeside,
    }
}

/// Names where a keeper stands beside the first `estafette` that the plugin finds, or nothing where it finds none.
fn place_beside_the_program(
    environment: &impl Fn(Variable) -> Option<OsString>,
    programs: &impl Programs,
) -> Option<PathBuf> {
    let installed = non_empty_variable(environment, HOME_VARIABLE)
        .map(|home| home.join(INSTALLED_PROGRAMS_UNDER_HOME));
    let search_path = environment(Variable::SearchPath).unwrap_or_default();
    installed
        .into_iter()
        .chain(std::env::split_paths(&search_path))
        .find(|directory| programs.can_be_run(&directory.join(BINARY_EXECUTABLE_NAME)))
        .map(|directory| directory.join(KEEPER_EXECUTABLE_NAME))
}

/// Tells whether the environment hands over a key and an invitation, neither of which blanks alone are.
fn hands_over_all_that_a_session_cannot_start_without(
    environment: &impl Fn(Variable) -> Option<OsString>,
) -> bool {
    [KEY_VARIABLE, INVITATION_VARIABLE].iter().all(|variable| {
        environment(*variable).is_some_and(|text| !text.to_string_lossy().trim().is_empty())
    })
}

/// Reads the version in the line that a keeper tells it by.
fn version_in(line: &str) -> Option<String> {
    line.trim_end()
        .strip_prefix(KEEPER_EXECUTABLE_NAME)?
        .strip_prefix(VERSION_SEPARATOR)
        .map(str::to_owned)
}
