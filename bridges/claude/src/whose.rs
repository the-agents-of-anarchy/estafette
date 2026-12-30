use std::fmt;

use serde::Deserialize;

/// What the tools of a server answer that nothing keeps from the network and that waits for its agent to call `join`.
const WAITS_FOR_A_JOIN: &str = "Join first, with the name you were given.";
/// The words between which a keeper names a network that is not on this machine.
const AROUND_A_NETWORK_THAT_IS_NOT_HERE: (&str, &str) = ("there is no network ", " here: ");

/// Whose a server is, as its inbox socket tells it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct Whose {
    #[serde(flatten)]
    pub membership: Membership,
    /// The name under which this machine knows the network that the server serves, none where it knows it by none.
    pub network: Option<String>,
    /// Whether a client takes up the server's messages, which the server tells only where none does.
    #[serde(default = "attached_where_untold")]
    pub attached: bool,
}

/// Whether a server is in a network, and as whom.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(untagged)]
pub enum Membership {
    /// It has joined under the name.
    Joined { name: String },
    /// The join at its start still asks for the name.
    Joining { joining: String },
    /// It is in no network, for what its tools answer then.
    NotJoined { not_joined: String },
}

impl Whose {
    /// The network to look at for this server: the one it names, or else the one that is not here and so kept it out.
    #[must_use]
    pub fn network_to_look_at(&self) -> Option<&str> {
        self.network.as_deref().or_else(|| {
            let (before, after) = AROUND_A_NETWORK_THAT_IS_NOT_HERE;
            let (_, named_first) = self.membership.what_keeps_it_out()?.split_once(before)?;
            let (network, _) = named_first.split_once(after)?;
            Some(network)
        })
    }
}

impl Membership {
    /// The sentence on what keeps the server from its network, none where it is in one, asks for its name, or waits for its agent alone.
    #[must_use]
    pub fn what_keeps_it_out(&self) -> Option<&str> {
        match self {
            Self::NotJoined { not_joined } if not_joined != WAITS_FOR_A_JOIN => Some(not_joined),
            Self::NotJoined { .. } | Self::Joined { .. } | Self::Joining { .. } => None,
        }
    }
}

/// What a line that says nothing of it tells of the clients that take up messages: that one does.
const fn attached_where_untold() -> bool {
    true
}

impl fmt::Display for Whose {
    /// Writes a line for each thing told, a word and what it tells, for a reader that has no JSON parser.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (word, told) = match &self.membership {
            Membership::Joined { name } => ("joined", name),
            Membership::Joining { joining } => ("joining", joining),
            Membership::NotJoined { not_joined }
                if self.membership.what_keeps_it_out().is_some() =>
            {
                ("kept-out", not_joined)
            }
            Membership::NotJoined { not_joined } => ("waiting", not_joined),
        };
        writeln!(formatter, "{word} {}", on_one_line(told))?;
        if let Some(network) = &self.network {
            writeln!(formatter, "network {}", on_one_line(network))?;
        }
        let attached = if self.attached { "yes" } else { "no" };
        write!(formatter, "attached {attached}")
    }
}

/// The text with a blank in the place of each line end and other run of blanks.
fn on_one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<&str>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sentence stands in the program's own list of what its tools answer.
    #[test]
    fn the_server_says_as_whom_12_the_words_of_a_server_that_waits_for_a_join_are_the_programs_own()
    {
        assert!(
            include_str!("../../../core/src/errors.rs").contains(&format!(
                "Self::NotJoined => Cow::Borrowed(\"{WAITS_FOR_A_JOIN}\")"
            )),
            "the program words it otherwise"
        );
    }
}
