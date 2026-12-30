//! The members kept in one network, whose refusals are of a member alone.

use std::path::PathBuf;
use std::sync::Arc;

use estafette::clock::RuntimeClock;
use estafette::dirs::OperatingSystemFilesystem;
use estafette::handle::Handle;
use iroh::PublicKey;
use tokio::runtime::Runtime;

use crate::card_files::{CardFiles, MembersUnread};
use crate::cards::{Listing, SeedSource};
use crate::kept_directories::KeptDirectories;
use crate::member_refused::MemberRefused;
use crate::place::LockedDirectory;
use crate::sidecar::HeldSidecar;

/// The members kept in a network, whether or not its file stands.
pub struct Members(CardFiles);

impl Members {
    /// The members kept in the network in the directories, a new key made of a seed from the source.
    pub fn of(
        network: Handle,
        directories: KeptDirectories,
        filesystem: OperatingSystemFilesystem,
        fill_seed: &SeedSource,
    ) -> Self {
        Self(CardFiles::new(
            directories,
            network,
            filesystem,
            Arc::clone(fill_seed),
        ))
    }

    /// Refuses the member of the name that could not be made here, and makes nothing.
    pub fn require_can_be_made(&self, name: &Handle) -> Result<(), MemberRefused> {
        self.0.require_card_can_be_made(name)
    }

    /// Makes the directory of the members where it is missing, for the member of the name, and returns it.
    pub fn directory_made(&self, name: &Handle) -> Result<PathBuf, MemberRefused> {
        self.0.directory_made(name)
    }

    /// Makes the member of the name while the lock on that directory is held, and tells its public key.
    pub fn made(
        &self,
        name: &Handle,
        _alone: &LockedDirectory,
    ) -> Result<PublicKey, MemberRefused> {
        #[expect(
            clippy::disallowed_methods,
            reason = "the lock is taken in the one place where a member is made"
        )]
        let made = self.0.make_card(name);
        made
    }

    /// The key kept under the name, locked for as long as the value lives.
    pub fn held_key(
        &self,
        name: &Handle,
        clock: &RuntimeClock,
        runtime: &Runtime,
    ) -> Result<HeldSidecar, MemberRefused> {
        let public_key = self.0.kept_key(name)?;
        runtime.block_on(self.0.hold_key(name, &public_key, clock))
    }

    /// The name and the public key of each member, and what is wrong with each card that cannot be used.
    pub fn listing(&self) -> Result<Listing, MembersUnread> {
        self.0.listing()
    }

    /// The public key of each member.
    pub fn public_keys(&self) -> Result<Vec<PublicKey>, MembersUnread> {
        self.0.keys_of_every_member()
    }
}
