//! The members kept in one network, whose refusals are of a member alone.

use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use estafette::clock::RuntimeClock;
use estafette::dirs::{DirectoryFilesystem, OperatingSystemFilesystem};
use estafette::handle::Handle;
use iroh::PublicKey;
use tokio::runtime::Runtime;

use crate::card_files::{CardFiles, MembersUnread};
use crate::cards::{Listing, SeedSource};
use crate::free_directory::LockedDirectory;
use crate::kept_directories::KeptDirectories;
use crate::member_refused::MemberRefused;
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

    /// The directory of the members, whether or not it stands.
    pub fn directory(&self) -> PathBuf {
        self.0.cards_directory()
    }

    /// Refuses a name that a member has or whose key cannot be completed, and makes nothing.
    pub fn require_name_is_free(&self, name: &Handle) -> Result<(), MemberRefused> {
        self.0.require_name_is_free(name)
    }

    /// Has the filesystem make the directory of the members where it is missing, for the member of the name.
    pub fn make_directory(
        &self,
        name: &Handle,
        filesystem: &impl DirectoryFilesystem,
    ) -> Result<(), MemberRefused> {
        self.0.make_directory(name, filesystem)
    }

    /// The refusal of the member of the name that this directory does not take, for what the system says of it.
    pub fn untaken(&self, name: &Handle, source: io::Error) -> MemberRefused {
        self.0.untaken(name, source)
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
