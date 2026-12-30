//! Where the keeper of a scratch machine keeps a network's file, the owner key, and each card with its key.

use std::path::{Path, PathBuf};

use estafette::handle::Handle;

/// The two directories in which the keeper keeps what says who somebody is.
pub struct KeptFiles {
    networks: PathBuf,
    cards: PathBuf,
}

impl KeptFiles {
    /// The files beneath the base directories for configuration and for data.
    pub fn under(config_home: &Path, data_home: &Path) -> Self {
        Self {
            networks: config_home.join("estafette/networks"),
            cards: data_home.join("estafette/cards"),
        }
    }

    /// The network's file.
    pub fn network_config_file(&self, network: &Handle) -> PathBuf {
        self.networks.join(format!("{}.toml", network.as_str()))
    }

    /// The file of the network's owner key.
    pub fn owner_key_file(&self, network: &Handle) -> PathBuf {
        self.networks
            .join(format!("{}.owner.key", network.as_str()))
    }

    /// The directory of the network's cards.
    pub fn cards_directory(&self, network: &Handle) -> PathBuf {
        self.cards.join(network.as_str())
    }

    /// The card's file.
    pub fn card_file(&self, network: &Handle, card: &Handle) -> PathBuf {
        self.cards_directory(network)
            .join(format!("{}.yaml", card.as_str()))
    }

    /// The file of the key beside the card.
    pub fn card_sidecar_file(&self, network: &Handle, card: &Handle) -> PathBuf {
        self.cards_directory(network)
            .join(format!("{}.key", card.as_str()))
    }
}
