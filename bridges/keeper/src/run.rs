//! The word `run`: a command of estafette, told of this keeper, in this program's place or beside it.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use estafette::cli::keeper::CommandOfAKeeper;
use estafette::keeper::KEEPER_FLAG;
use estafette::program::Program;
use estafette_trace::Variable;
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use tokio::process::Child;
use tokio::signal::unix::{SignalKind, signal};

/// The commands that ask a keeper, by the names they are typed by.
pub fn commands_of_a_keeper() -> String {
    CommandOfAKeeper::ALL.map(CommandOfAKeeper::name).join(", ")
}

/// A command of estafette that asks a keeper, with the words that a person typed after its name.
pub struct CommandTyped {
    command: CommandOfAKeeper,
    words: Vec<OsString>,
}

impl CommandTyped {
    /// The command that the first of the words names, the others following it as they were typed.
    pub fn of(words: Vec<OsString>) -> Result<Self, TakesNoKeeper> {
        let mut words = words.into_iter();
        let typed = words.next().unwrap_or_default();
        CommandOfAKeeper::ALL
            .into_iter()
            .find(|command| typed == command.name())
            .map(|command| Self {
                command,
                words: words.collect(),
            })
            .ok_or(TakesNoKeeper { typed })
    }

    /// The command without another word.
    pub const fn alone(command: CommandOfAKeeper) -> Self {
        Self {
            command,
            words: Vec::new(),
        }
    }
}

/// A word stands where a command that asks a keeper is typed.
pub struct TakesNoKeeper {
    typed: OsString,
}

impl fmt::Display for TakesNoKeeper {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "'{}' is no command that takes `{KEEPER_FLAG}`, so nothing was started; those that do: {}",
            self.typed.to_string_lossy(),
            commands_of_a_keeper()
        )
    }
}

/// Where the programs of this machine are.
pub struct ProgramsHere {
    /// The path of this keeper.
    pub own: PathBuf,
    /// The directories in which a program is looked for by its name.
    pub searched: Vec<PathBuf>,
    /// Whether a program that some user may start stands at the path.
    pub is_program: fn(&Path) -> bool,
}

/// What kept the command from being run.
pub enum NotRun {
    NoEstafette {
        beside: PathBuf,
        searched: Vec<PathBuf>,
    },
    NotStarted {
        program: OsString,
        source: io::Error,
    },
}

impl fmt::Display for NotRun {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = Program::Estafette;
        match self {
            Self::NoEstafette { beside, searched } => {
                write!(
                    formatter,
                    "found no program `{name}`: neither beside this one, in {}, nor in a directory of {}",
                    beside.display(),
                    Variable::SearchPath
                )?;
                for (directory, before) in searched
                    .iter()
                    .zip(std::iter::once(": ").chain(std::iter::repeat(", ")))
                {
                    write!(formatter, "{before}{}", directory.display())?;
                }
                Ok(())
            }
            Self::NotStarted { program, source } => write!(
                formatter,
                "cannot start {}: {source}",
                program.to_string_lossy()
            ),
        }
    }
}

impl ProgramsHere {
    /// The estafette beside this keeper, else the first in the directories that are searched.
    fn estafette(&self) -> Result<PathBuf, NotRun> {
        let beside = self.own.parent().unwrap_or(&self.own);
        std::iter::once(beside)
            .chain(self.searched.iter().map(PathBuf::as_path))
            .map(|directory| directory.join(Program::Estafette.name()))
            .find(|program| (self.is_program)(program))
            .ok_or_else(|| NotRun::NoEstafette {
                beside: beside.to_owned(),
                searched: self.searched.clone(),
            })
    }

    /// The estafette of this machine with the command as its arguments, told of this keeper before every word that was typed.
    fn told_of_this_keeper(&self, typed: &CommandTyped) -> Result<Command, NotRun> {
        let mut estafette = Command::new(self.estafette()?);
        estafette
            .args([
                OsStr::new(typed.command.name()),
                OsStr::new(KEEPER_FLAG),
                self.own.as_os_str(),
            ])
            .args(&typed.words);
        Ok(estafette)
    }

    /// Runs the command in the place of this program, whose streams, signals and end are the command's from then on, or says why this program goes on.
    pub fn run_in_this_programs_place(&self, typed: &CommandTyped) -> NotRun {
        match self.told_of_this_keeper(typed) {
            Ok(mut estafette) => {
                let source = estafette.exec();
                NotRun::not_started(&estafette, source)
            }
            Err(not_run) => not_run,
        }
    }

    /// Runs the command to its end on the streams of this program, which passes on each signal that asks it to end.
    pub async fn run_beside_this_program(&self, typed: &CommandTyped) -> Result<(), NotRun> {
        let estafette = self.told_of_this_keeper(typed)?;
        let heard = |kind| signal(kind).map_err(|source| NotRun::not_started(&estafette, source));
        let mut hangups = heard(SignalKind::hangup())?;
        let mut interrupts = heard(SignalKind::interrupt())?;
        let mut terminations = heard(SignalKind::terminate())?;
        let mut estafette = tokio::process::Command::from(estafette);
        let mut running = estafette
            .spawn()
            .map_err(|source| NotRun::not_started(estafette.as_std(), source))?;
        loop {
            let asked_to_end_by = tokio::select! {
                _ended = running.wait() => return Ok(()),
                _heard = hangups.recv() => Signal::SIGHUP,
                _heard = interrupts.recv() => Signal::SIGINT,
                _heard = terminations.recv() => Signal::SIGTERM,
            };
            pass_on(asked_to_end_by, &running);
        }
    }
}

impl NotRun {
    /// The failure to start the program.
    fn not_started(estafette: &Command, source: io::Error) -> Self {
        Self::NotStarted {
            program: estafette.get_program().to_owned(),
            source,
        }
    }

    /// The failure to start estafette before it was looked for.
    pub fn not_looked_for(source: io::Error) -> Self {
        Self::NotStarted {
            program: Program::Estafette.name().into(),
            source,
        }
    }
}

/// Sends the signal to the program that was started, unless it has ended.
fn pass_on(signal: Signal, running: &Child) {
    if let Some(process) = running.id().and_then(|id| i32::try_from(id).ok()) {
        let _sent_unless_ended = kill(Pid::from_raw(process), signal);
    }
}
