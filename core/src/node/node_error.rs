use std::fmt;

use crate::config::{AcceptedValue, OWNER_FIELD, SECRET_FIELD};
use crate::keys::KeyError;
use crate::net::gossip::GossipError;

/// The key of the network configuration that did not parse.
#[derive(Debug)]
pub enum NetworkKeyField {
    Secret,
    Owner,
}

impl fmt::Display for NetworkKeyField {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Secret => SECRET_FIELD,
            Self::Owner => OWNER_FIELD,
        })
    }
}

/// Why the node did not start.
#[derive(Debug)]
pub enum NodeError {
    NetworkKeyInvalid {
        field: NetworkKeyField,
        source: KeyError,
    },
    KnownHostInvalid {
        id: String,
    },
    Topic(GossipError),
    TopicClosedBeforeHandle,
}

impl fmt::Display for NodeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NetworkKeyInvalid { field, source } => write!(
                formatter,
                "the network configuration's {field} is refused: {source}"
            ),
            Self::KnownHostInvalid { id } => write!(
                formatter,
                "known host {id} needs a node id of {} and a relay of {}",
                AcceptedValue::HexKey,
                AcceptedValue::RelayUrl
            ),
            Self::Topic(source) => {
                write!(formatter, "cannot subscribe to the gossip topic: {source}")
            }
            Self::TopicClosedBeforeHandle => {
                formatter.write_str("the gossip topic closed before this node took its own name")
            }
        }
    }
}

impl std::error::Error for NodeError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_tools_decision_6_a_topic_that_closed_too_early_is_told_of_in_terms_of_a_name() {
        assert_eq!(
            NodeError::TopicClosedBeforeHandle.to_string(),
            "the gossip topic closed before this node took its own name"
        );
    }
}
