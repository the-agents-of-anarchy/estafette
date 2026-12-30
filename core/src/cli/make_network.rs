//! The text of a new network, and the command that prints one and keeps nothing.

use std::fmt;
use std::io::{self, Write};
use std::path::Path;

use iroh::PublicKey;

use crate::config::{ConfigError, NetworkConfig};
use crate::crypto::KEY_LEN;
use crate::keys::{
    generate_network_secret, generate_secret_key, render_network_secret, render_public_key,
};

/// What a refusal names in place of a file where a network is printed.
const THE_NEW_NETWORK: &str = "the new network";

/// The text of the configuration of a new network of the owner with a fresh secret and no host, the path naming it where it is refused.
///
/// # Errors
///
/// Returns a `ConfigError` when the text cannot be made.
pub fn new_network_text(
    owner: &PublicKey,
    path: &Path,
    fill_from_secure_source: impl FnMut(&mut [u8; KEY_LEN]),
) -> Result<String, ConfigError> {
    NetworkConfig {
        secret: render_network_secret(&generate_network_secret(fill_from_secure_source)),
        owner: render_public_key(owner),
        hosts: Vec::new(),
    }
    .validated_text(path)
}

/// Prints the text of a new network that names no host to `result`, and lets the key of its owner go.
///
/// # Errors
///
/// Returns [`NetworkNotPrinted`] when the result cannot be written.
pub fn print_new_network(
    mut fill_from_secure_source: impl FnMut(&mut [u8; KEY_LEN]),
    result: &mut impl Write,
) -> Result<(), NetworkNotPrinted> {
    let owner = generate_secret_key(&mut fill_from_secure_source).public();
    new_network_text(&owner, Path::new(THE_NEW_NETWORK), fill_from_secure_source)
        .map_err(NetworkNotPrinted::NoText)
        .and_then(|text| {
            result
                .write_all(text.as_bytes())
                .and_then(|()| result.flush())
                .map_err(NetworkNotPrinted::Output)
        })
}

/// Why a new network was not printed, stated for whoever ran the command.
#[derive(Debug)]
pub enum NetworkNotPrinted {
    NoText(ConfigError),
    Output(io::Error),
}

impl fmt::Display for NetworkNotPrinted {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoText(refusal) => write!(formatter, "{refusal}"),
            Self::Output(source) => write!(formatter, "cannot write the result: {source}"),
        }
    }
}
