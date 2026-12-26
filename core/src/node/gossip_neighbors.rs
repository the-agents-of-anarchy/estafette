//! Who the gossip neighbors of a member or an observer are, as its topic tells of them, across a lag that may have swallowed the end of some.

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
pub struct GossipNeighbors {
    told: BTreeMap<EndpointId, Told>,
    topic_lagged: bool,
    is_cut_off: bool,
}

impl GossipNeighbors {
    /// Notes a neighbor that came up.
    pub fn up(&mut self, node: EndpointId) {
        self.told.insert(node, Told::SinceTheLastLag);
    }

    /// Notes a neighbor that went down.
    pub fn down(&mut self, node: EndpointId) {
        let was_noted = self.told.remove(&node).is_some();
        self.is_cut_off |= was_noted && self.told.is_empty();
    }

    /// Tells whether the last neighbor noted has gone since this was last asked, so that a neighbor that came up since brings a node back that heard nobody and that nobody heard.
    pub(super) const fn take_cut_off(&mut self) -> bool {
        std::mem::replace(&mut self.is_cut_off, false)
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
