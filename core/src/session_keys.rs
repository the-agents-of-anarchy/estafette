//! The key of a session's member in the two forms it comes in: kept in this machine's card files, where a name finds it and a lock holds it, or handed to the process itself, where no file and no lock is behind it.

use std::ffi::OsString;
use std::fmt;

use estafette_trace::{KEY_VARIABLE, Variable};
use iroh::{PublicKey, SecretKey};

use crate::card::PublicMapping;
use crate::card_files::CardFiles;
use crate::clock::MonotonicTime;
use crate::errors::ErrorCode;
use crate::handle::Handle;
use crate::keys::{HEX_CHARS_PER_KEY, parse_secret_key};
use crate::sidecar::HeldSidecar;

/// What `join` notes to a session with card files in a network that names no host, in the words of spec/network-on-one-machine.md decision 15.
const REACH_OF_CARD_FILES_WITHOUT_A_HOST: &str = "this network names no host: only sessions that use the same cards directory here can meet you. To meet others, a person joins their network by its invitation, or gives this one a host; once a host is added, every session that runs here must be started again";
/// What `join` and the doctor say of a session that is handed its key in a network that names no host.
pub(crate) const REACH_OF_A_HANDED_KEY_WITHOUT_A_HOST: &str = "this network names no host, and a session that was handed its key meets others through a host. To meet them, a person joins their network by its invitation, or gives this one a host; once a host is added, every session of this network must be started again";

/// Where a session gets its member's key.
pub enum SessionKeys {
    /// From the card files of this machine, by the name the session joins under.
    CardFiles(CardFiles),
    /// From what started the process, the same for whatever name the session joins under.
    Handed(HandedKey),
}

impl SessionKeys {
    /// The key of a member that is kept already.
    pub(crate) const fn of_a_kept_member(&self) -> KeyAsked<'_> {
        match self {
            Self::CardFiles(files) => KeyAsked::OfAStandingCard(files),
            Self::Handed(key) => KeyAsked::Handed(key),
        }
    }

    /// The key of a member to be made, `ErrorCode::KeyWasHanded` where this session has the one it was handed.
    pub(crate) const fn of_a_new_member(&self) -> Result<KeyAsked<'_>, ErrorCode> {
        match self {
            Self::CardFiles(files) => Ok(KeyAsked::OfANewCard(files)),
            Self::Handed(_) => Err(ErrorCode::KeyWasHanded),
        }
    }

    /// Whom the session can meet in a network that names no host, and what a person does about it.
    pub(crate) const fn reach_without_a_host(&self) -> &'static str {
        match self {
            Self::CardFiles(_) => REACH_OF_CARD_FILES_WITHOUT_A_HOST,
            Self::Handed(_) => REACH_OF_A_HANDED_KEY_WITHOUT_A_HOST,
        }
    }

    /// What an agent that chose its name by itself is told to do beside giving that name to `join`, empty where that is all.
    pub(crate) const fn also_asked_for_a_chosen_name(&self) -> &'static str {
        match self {
            Self::CardFiles(_) => ", and add `new: true`",
            Self::Handed(_) => "",
        }
    }
}

/// A member's key handed to this process itself, which no debug text can show, since it has none.
#[derive(Clone)]
pub struct HandedKey(SecretKey);

impl HandedKey {
    /// The key in the environment's variable for it, none where that is unset or empty.
    ///
    /// # Errors
    /// `HandedKeyInvalid` where the variable holds anything but a key as a key file holds it.
    pub fn in_environment(
        environment: impl Fn(Variable) -> Option<OsString>,
    ) -> Result<Option<Self>, HandedKeyInvalid> {
        environment(KEY_VARIABLE)
            .filter(|text| !text.is_empty())
            .map(|text| {
                text.to_str()
                    .and_then(|text| parse_secret_key(text).ok())
                    .map(Self)
                    .ok_or(HandedKeyInvalid)
            })
            .transpose()
    }

    /// The public key by which others know the member.
    pub(crate) fn public_key(&self) -> PublicKey {
        self.0.public()
    }
}

/// The variable for a member's key holds something else, of which nothing is told.
#[derive(Debug)]
pub struct HandedKeyInvalid;

impl fmt::Display for HandedKeyInvalid {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "`{KEY_VARIABLE}` holds no key; {HEX_CHARS_PER_KEY} hexadecimal characters are wanted."
        )
    }
}

impl std::error::Error for HandedKeyInvalid {}

/// Whose key a join asks for.
#[derive(Clone, Copy)]
pub(crate) enum KeyAsked<'keys> {
    OfAStandingCard(&'keys CardFiles),
    OfANewCard(&'keys CardFiles),
    Handed(&'keys HandedKey),
}

/// A member that a join has found and not yet taken: its name, what it shows of itself, and the key it can take.
pub(crate) struct MemberToJoin<'keys> {
    pub(crate) name: Handle,
    pub(crate) public: PublicMapping,
    pub(crate) key: KeyToTake<'keys>,
}

/// The key of a member that a join has found and not yet taken.
pub(crate) enum KeyToTake<'keys> {
    InCardFiles {
        files: &'keys CardFiles,
        public_key: PublicKey,
    },
    Handed(&'keys HandedKey),
}

impl MemberToJoin<'_> {
    /// Takes the member's key for this process, by the lock of its key file within the lock retry window on the clock, or at once where it was handed.
    pub(crate) async fn take_key(&self, clock: &dyn MonotonicTime) -> Result<TakenKey, ErrorCode> {
        match &self.key {
            KeyToTake::InCardFiles { files, public_key } => files
                .hold_key(&self.name, public_key, clock)
                .await
                .map(TakenKey::OfACard),
            KeyToTake::Handed(key) => Ok(TakenKey::Handed((*key).clone())),
        }
    }
}

/// The key a session is a member by, for as long as it is one.
pub enum TakenKey {
    /// Of a card, whose key file this process holds the lock of.
    OfACard(HeldSidecar),
    /// Handed to this process, which nothing keeps another one from being handed too.
    Handed(HandedKey),
}

impl From<HeldSidecar> for TakenKey {
    fn from(lock: HeldSidecar) -> Self {
        Self::OfACard(lock)
    }
}

impl TakenKey {
    /// The member's secret key, which is also its node's endpoint key.
    pub(crate) const fn secret_key(&self) -> &SecretKey {
        match self {
            Self::OfACard(lock) => lock.secret_key(),
            Self::Handed(HandedKey(key)) => key,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::crypto::KEY_LEN;
    use crate::keys::render_secret_key;

    /// The key of the seed as a session takes it from its environment.
    pub fn handed_key(seed: u8) -> HandedKey {
        let key = SecretKey::from_bytes(&[seed; KEY_LEN]);
        HandedKey::in_environment(|_variable| Some(render_secret_key(&key).into()))
            .unwrap()
            .unwrap()
    }
}
