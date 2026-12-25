//! Who a member's gossip neighbors are, as its topic tells of them, across a lag that may have swallowed the end of some.

use std::collections::BTreeMap;
use std::num::NonZeroUsize;

use iroh::EndpointId;

/// Whether the topic has lagged since it told of a neighbor, so that the neighbor may have gone untold.
#[derive(PartialEq, Eq)]
enum Told {
    BeforeTheLastLag,
    SinceTheLastLag,
}

/// The gossip neighbors the topic told of and did not tell gone, on the topic joined last.
#[derive(Default)]
pub(super) struct GossipNeighbors {
    told: BTreeMap<EndpointId, Told>,
    topic_lagged: bool,
}

impl GossipNeighbors {
    /// Notes a neighbor that came up.
    pub(super) fn up(&mut self, node: EndpointId) {
        self.told.insert(node, Told::SinceTheLastLag);
    }

    /// Notes a neighbor that went down.
    pub(super) fn down(&mut self, node: EndpointId) {
        self.told.remove(&node);
    }

    /// Notes that the topic lagged, so events were dropped, among them perhaps a neighbor's coming or the end of any noted one.
    pub(super) fn topic_lagged(&mut self) {
        self.topic_lagged = true;
        for told in self.told.values_mut() {
            *told = Told::BeforeTheLastLag;
        }
    }

    /// Whether the topic may hold a neighbor: one is noted, or the topic lagged since it was joined.
    pub(super) fn may_hold_one(&self) -> bool {
        self.topic_lagged || !self.told.is_empty()
    }

    /// Whether the topic told of a neighbor since it last lagged.
    pub(super) fn hold_one_told_since_the_last_lag(&self) -> bool {
        self.told
            .values()
            .any(|told| *told == Told::SinceTheLastLag)
    }

    /// How many of the members are neighbors, none when no member is.
    pub(super) fn count_among(&self, members: &[EndpointId]) -> Option<NonZeroUsize> {
        NonZeroUsize::new(
            members
                .iter()
                .filter(|member| self.told.contains_key(*member))
                .count(),
        )
    }
}
