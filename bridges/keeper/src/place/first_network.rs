//! The network `local` of a machine that has none, which is made for whoever reads it or for a member that is to live in it.

use estafette::handle::Handle;

use super::{CardsDirectory, NetworksDirectory, WITHOUT_A_DATA_BASE};
use crate::free_directory::{FreeDirectory, LockedDirectory};
use crate::network_commands::{
    Failure, NetworkToServeError, create_network_unless_another_session_does,
    network_of_this_machine, owner_key,
};
use crate::refusal::Refusal;
use crate::verbs::{Machine, text_of_network};

/// Refuses the network where the disk takes none or an owner key left alone here is none, waits for nobody and makes nothing.
pub fn require_can_be_made(machine: &Machine) -> Result<(), Refusal> {
    FreeDirectory::require_one_can_be_made(
        NetworksDirectory::of(&machine.directories, WITHOUT_A_DATA_BASE),
        machine.filesystem,
        machine.locking,
        || network_that_came(machine),
    )
}

/// Makes the network and tells its text after a line with its name, or that of the one that came before the lock did.
pub fn told(machine: &Machine) -> Result<String, Refusal> {
    text_of_network(&made(machine)?, machine)
}

/// Where the first member of a machine is made.
pub(super) enum HomeOfAFirstMember {
    /// In `local`, while no other keeper writes in the directory of its cards.
    Local(LockedDirectory),
    /// In the network that came before the lock did, whose cards nobody has looked at.
    NetworkThatCame(Handle),
}

/// Makes the network for a member whose cards' directory a look found free, and that directory once the lock on the networks is let go.
pub(super) fn made_for_a_member(
    cards: FreeDirectory<'_, CardsDirectory<'_>, ()>,
    machine: &Machine,
) -> Result<HomeOfAFirstMember, Refusal> {
    let network = made(machine)?;
    if network == Handle::local_network() {
        let (alone, ()) = cards.made()?;
        Ok(HomeOfAFirstMember::Local(alone))
    } else {
        Ok(HomeOfAFirstMember::NetworkThatCame(network))
    }
}

/// Makes the network, or tells of the one that came before the lock did, and lets the lock go.
fn made(machine: &Machine) -> Result<Handle, Refusal> {
    let (alone, came) = FreeDirectory::looked_for(
        NetworksDirectory::of(&machine.directories, WITHOUT_A_DATA_BASE),
        machine.filesystem,
        machine.locking,
        || network_that_came(machine),
    )?
    .made()?;
    if let Some(came) = came {
        return Ok(came);
    }
    let network = Handle::local_network();
    create_network_unless_another_session_does(
        &network,
        &alone,
        &machine.directories,
        &machine.filesystem,
        |seed| (machine.fill_seed)(seed),
    )
    .map_err(NetworkToServeError::from)?;
    Ok(network)
}

/// The network that another keeper made since none was found here, none where one can still be made.
fn network_that_came(machine: &Machine) -> Result<Option<Handle>, Refusal> {
    let came = network_of_this_machine(&machine.directories, &machine.filesystem)?;
    if came.is_none() {
        require_a_lone_owner_key_is_one(machine)?;
    }
    Ok(came)
}

/// Refuses what stands as the owner key of the network `local` and is none.
fn require_a_lone_owner_key_is_one(machine: &Machine) -> Result<(), Refusal> {
    match owner_key(
        &Handle::local_network(),
        &machine.directories,
        &machine.filesystem,
    ) {
        Ok(_) | Err(Failure::NoOwnerKey { .. }) => Ok(()),
        Err(refusal) => Err(refusal.into()),
    }
}
