//! The programs that a person types commands to, and the refusals whose sentences name such a command.

use std::fmt;

/// A program that a person types commands to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Program {
    Estafette,
    Keeper,
}

impl Program {
    /// The name the program is typed by.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Estafette => "estafette",
            Self::Keeper => "estafette-keeper",
        }
    }

    /// The command about a network, as it is typed.
    pub(crate) fn network_command(self, words: &str) -> String {
        format!("`{self} network {words}`")
    }

    /// The command that joins a network, as it is typed.
    pub(crate) fn join_network_command(self) -> String {
        self.network_command("join '<invitation>'")
    }

    /// The command that makes the network, as it is typed.
    pub(crate) fn create_network_command(self, network: &str) -> String {
        self.network_command(&format!("create {network}"))
    }
}

impl fmt::Display for Program {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

/// A refusal whose sentence may name a command, which is one of the program that tells it.
pub trait ToldByAProgram {
    /// Writes the sentence as the program tells it.
    ///
    /// # Errors
    ///
    /// Fails when the formatter does.
    fn tell(&self, program: Program, formatter: &mut fmt::Formatter<'_>) -> fmt::Result;

    /// The refusal as the program tells it.
    fn told_by(&self, program: Program) -> Told<'_, Self>
    where
        Self: Sized,
    {
        Told {
            refusal: self,
            program,
        }
    }
}

/// A refusal in the words of one program.
pub struct Told<'refusal, Refusal> {
    refusal: &'refusal Refusal,
    program: Program,
}

impl<Refusal: ToldByAProgram> fmt::Display for Told<'_, Refusal> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.refusal.tell(self.program, formatter)
    }
}
