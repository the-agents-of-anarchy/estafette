//! The command that prints by what a program knows that two invitations lead to one network.

use std::fmt;
use std::io::{self, Write};

use super::handed_invitation::{HandedInvitation, InvitationRefused};
use crate::event::ExitStatus;
use crate::session_start::NO_NETWORK_HANDED_OVER;

/// Prints the mark of the network that the invitation leads to, as one line to `result`.
///
/// # Errors
///
/// Returns [`NetworkMarkNotShown`] where no invitation is handed over, where it is not taken, and where the result cannot be written.
pub fn print_network_mark(
    invitation: Option<&HandedInvitation>,
    result: &mut impl Write,
) -> Result<(), NetworkMarkNotShown> {
    let invited = invitation
        .ok_or(NetworkMarkNotShown::NothingHandedOver)?
        .network()
        .map_err(NetworkMarkNotShown::Invitation)?;
    writeln!(result, "{}", invited.mark.text())
        .and_then(|()| result.flush())
        .map_err(NetworkMarkNotShown::Output)
}

/// Why no mark was printed, stated for whoever ran the command.
#[derive(Debug)]
pub enum NetworkMarkNotShown {
    NothingHandedOver,
    Invitation(InvitationRefused),
    Output(io::Error),
}

impl NetworkMarkNotShown {
    /// How a process ends that this stops: as a usage error when the invitation is at fault.
    #[must_use]
    pub const fn exit_status(&self) -> ExitStatus {
        match self {
            Self::Invitation(_) => ExitStatus::UsageError,
            Self::NothingHandedOver | Self::Output(_) => ExitStatus::Failure,
        }
    }
}

impl fmt::Display for NetworkMarkNotShown {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NothingHandedOver => formatter.write_str(NO_NETWORK_HANDED_OVER),
            Self::Invitation(refusal) => write!(formatter, "{refusal}"),
            Self::Output(source) => write!(formatter, "cannot write the result: {source}"),
        }
    }
}
