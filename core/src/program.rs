//! The names of the two programs that a person types commands to, and the keeper's commands about a network as they are typed.

/// The name that this program is typed by.
pub const ESTAFETTE: &str = "estafette";
/// The name of the program that keeps a person's networks, cards and keys.
pub const KEEPER: &str = "estafette-keeper";

/// The keeper's command about a network, as it is typed.
#[must_use]
pub fn network_command(words: &str) -> String {
    format!("`{KEEPER} network {words}`")
}

/// The keeper's command that joins a network, as it is typed.
#[must_use]
pub fn join_network_command() -> String {
    network_command("join '<invitation>'")
}

/// The keeper's command that makes the network, as it is typed.
#[must_use]
pub fn create_network_command(network: &str) -> String {
    network_command(&format!("create {network}"))
}
