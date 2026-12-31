//! What the keeper says that the tests of its verbs and those of its typed commands both expect, each sentence written down once as a person reads it.

use super::home::STARTED_AGAIN;

/// The rule that each refusal of a name ends with.
pub const NAME_RULE: &str = "a name starts with a lowercase letter and holds only lowercase letters, digits and hyphens, at most 32 characters";
/// How an invitation comes into its variable, with which each refusal of what that holds goes on.
pub const INVITATION_FROM_A_FILE: &str = "`ESTAFETTE_INVITATION=\"$(cat <file>)\"` before the command puts it there from a file that only you can read; https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#add-a-second-machine shows how to bring one here";
/// The refusal of the owner key beside the file of `local` that is the key of another network.
pub const OWNER_KEY_OF_ANOTHER: &str = "<home>/.config/estafette/networks/local.owner.key is not the owner key of the network `local` here, so no session accepts a host that it certifies: move it to another place and keep it, since its own network gets no host without it";

/// The refusal of a network that is not here.
pub fn no_network_here(network: &str) -> String {
    format!(
        "there is no network {network} here: `estafette-keeper network create {network}` makes it, `estafette-keeper network join '<invitation>'` joins one"
    )
}

/// What is told of a new network that a session for which nobody names one passes by for `local`, after the new one's name.
pub const PASSED_BY_FOR_LOCAL: &str =
    ", but a session for which nobody names a network serves network local, which is here too. ";

/// That none of the several networks here, which are told by their names, is `local`.
pub fn no_local_among(names: &str) -> String {
    format!("There are several networks here and none is named `local`: {names}")
}

/// The refusal to choose among the networks here, which are told by their names.
pub fn several_networks(names: &str) -> String {
    format!(
        "{}. Set ESTAFETTE_NETWORK to the name of the one to work on. {STARTED_AGAIN}",
        no_local_among(names)
    )
}

/// How the files of a network are moved away to make room for another of its name.
pub fn moving_a_network_away(network: &str) -> String {
    format!(
        "move {network}.toml, and {network}.owner.key and {network}.removed-hosts if they are there, out of `<home>/.config/estafette/networks`. Keep the owner key: without it that network never gets another host"
    )
}

/// The refusal of the invitation to a network `office` beside another of that name, which serves once it is named so.
pub fn another_office_stands_here(naming_it: &str) -> String {
    format!(
        "network office already stands here with another secret or owner than the invitation in ESTAFETTE_INVITATION, so nothing was written. To use it as it is, unset ESTAFETTE_INVITATION and {naming_it}. To put the invited one in its place, end its sessions, and its host if one runs here, and {}. {STARTED_AGAIN}",
        moving_a_network_away("office")
    )
}

/// The refusal of a text in the variable that is no invitation, for the reason.
pub fn no_invitation(reason: &str) -> String {
    format!(
        "ESTAFETTE_INVITATION holds no invitation: {reason}; put the whole line there that `estafette-keeper network show-invitation <network>` prints where the network was made. {INVITATION_FROM_A_FILE}. {STARTED_AGAIN}"
    )
}

/// The refusal of an invitation in the variable that another version of estafette printed.
pub fn invitation_of_another_version() -> String {
    format!(
        "ESTAFETTE_INVITATION holds an invitation of another version of estafette: use the version that printed it, or an invitation that this one prints. {INVITATION_FROM_A_FILE}. {STARTED_AGAIN}"
    )
}
