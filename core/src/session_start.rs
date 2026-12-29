//! What a session of `estafette mcp` starts from: its keys, its network, its name and its card, handed over in one value that the edge of the program makes.

use std::path::PathBuf;

use crate::config::{ConfigError, NetworkConfig, SESSION_LOCK_WAIT, StandingNetworkFiles};
use crate::event::ConfigurationRewrite;
use crate::handle::Handle;
use crate::session_keys::SessionKeys;

/// All that makes a session somebody, handed to the server whole.
pub struct SessionStart {
    /// Where the session gets its member's key.
    pub keys: SessionKeys,
    /// The network the session joins.
    pub network: SessionNetwork,
    /// The name the session joins under at its start, none where its agent chooses one.
    pub name: Option<Handle>,
    /// The path of the text of the session's card, none where it is handed none.
    pub card: Option<PathBuf>,
}

/// The network of a session, with where the hosts it learns are kept.
pub struct SessionNetwork {
    pub config: NetworkConfig,
    pub keeping: NetworkKeeping,
}

/// Where a network is kept with the hosts that a session learns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetworkKeeping {
    /// In the network's file at the path.
    InFile(PathBuf),
    /// In this process alone, which was handed an invitation and could not write the network's file or found another program holding it.
    InThisProcessAlone,
}

impl From<PathBuf> for NetworkKeeping {
    fn from(config_file: PathBuf) -> Self {
        Self::InFile(config_file)
    }
}

impl NetworkKeeping {
    /// Merges the configuration into what is kept of its own network, which needs nothing where this process alone holds it.
    pub(crate) fn keep(
        &self,
        config: &NetworkConfig,
        files: &impl StandingNetworkFiles,
        now_unix_seconds: u64,
    ) -> Result<ConfigurationRewrite, ConfigError> {
        match self {
            Self::InFile(config_file) => config
                .rewrite(files, config_file, now_unix_seconds, SESSION_LOCK_WAIT)
                .map(|_merged| ConfigurationRewrite::Saved),
            Self::InThisProcessAlone => Ok(ConfigurationRewrite::NotNeeded),
        }
    }
}
