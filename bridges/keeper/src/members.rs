//! The members kept in one network, whose refusals are of a member alone, in the words that `join` has for them.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use estafette::card_files::{CardFiles, RegistryFailure};
use estafette::cli::cards::SeedSource;
use estafette::clock::RuntimeClock;
use estafette::dirs::{Directories, OperatingSystemFilesystem};
use estafette::event::RefusedJoin;
use estafette::handle::Handle;
use estafette::program::Program;
use estafette::sidecar::HeldSidecar;
use iroh::PublicKey;
use tokio::runtime::Runtime;

use crate::place::LockedDirectory;

/// Why a member's key is not handed out or a member not made, which this module alone tells, so that no other refusal passes for one.
pub struct MemberRefused(RefusedJoin);

impl MemberRefused {
    /// Whether a living session holds the member's key.
    pub const fn is_of_a_held_key(&self) -> bool {
        matches!(self.0, RefusedJoin::NameInUse(_))
    }
}

impl fmt::Display for MemberRefused {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

/// The members kept in a network, whether or not its file stands.
pub struct Members(CardFiles);

impl Members {
    /// The members kept in the network in the directories, a new key made of a seed from the source.
    pub fn of(
        network: Handle,
        directories: Directories,
        filesystem: OperatingSystemFilesystem,
        fill_seed: &SeedSource,
    ) -> Self {
        Self(CardFiles::new(
            Program::Keeper,
            directories,
            network,
            filesystem,
            Arc::clone(fill_seed),
        ))
    }

    /// Makes the directory of the members where it is missing, for the member of the name, and returns it.
    pub fn directory_made(&self, name: &Handle) -> Result<PathBuf, MemberRefused> {
        self.0
            .directory_made(name)
            .map_err(|refusal| MemberRefused(refusal.into()))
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
        made.map_err(MemberRefused)
    }

    /// The key kept under the name, locked for as long as the value lives.
    pub fn held_key(
        &self,
        name: &Handle,
        clock: &RuntimeClock,
        runtime: &Runtime,
    ) -> Result<HeldSidecar, MemberRefused> {
        let public_key = self
            .0
            .kept_key(name)
            .map_err(|refusal| MemberRefused(refusal.into()))?;
        runtime
            .block_on(self.0.hold_key(name, &public_key, clock))
            .map_err(MemberRefused)
    }

    /// The public key of each member.
    pub fn public_keys(&self) -> Result<Vec<PublicKey>, RegistryFailure> {
        self.0.keys_of_every_member()
    }
}
