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
    /// Notes a neighbor that came up, and tells whether the last neighbor noted had gone since one last came up, so that until now this node heard nobody and nobody heard it.
    pub fn up(&mut self, node: EndpointId) -> bool {
        self.told.insert(node, Told::SinceTheLastLag);
        std::mem::replace(&mut self.is_cut_off, false)
    }

    /// Notes a neighbor that went down.
    pub fn down(&mut self, node: EndpointId) {
        let was_noted = self.told.remove(&node).is_some();
        self.is_cut_off |= was_noted && self.told.is_empty();
    }

    /// Notes that the topic lagged, so events were dropped, among them perhaps a neighbor's coming or the end of any noted one.
    pub(super) fn topic_lagged(&mut self) {
        self.topic_lagged = true;
        for told in self.told.values_mut() {
            *told = Told::BeforeTheLastLag;
        }
    }

    /// Every neighbor noted, as a topic that ends leaves them.
    pub(super) fn left_by_the_topic(self) -> impl Iterator<Item = EndpointId> {
        self.told.into_keys()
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

    /// Whether the topic told of the node as a neighbor since it last lagged and has not told it gone.
    pub(super) fn hold_since_the_last_lag(&self, node: EndpointId) -> bool {
        self.told.get(&node) == Some(&Told::SinceTheLastLag)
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::GossipNeighbors;
    use crate::node::presence::tests::PROPERTY_CASES;
    use crate::seeded_draws::Draws;
    use crate::test_waits::secret_key;

    const NODE_SEEDS: [u8; 3] = [1, 2, 3];
    const STEPS_PER_CASE: usize = 40;

    #[test]
    fn spec_d18_a_member_is_cut_off_by_the_end_of_its_last_noted_neighbor_and_by_that_of_no_other()
    {
        for case in 0..PROPERTY_CASES {
            let mut draws = Draws::seeded(case);
            let mut neighbors = GossipNeighbors::default();
            let mut noted = BTreeSet::new();
            let mut is_cut_off = false;

            for step in 0..STEPS_PER_CASE {
                let seed = draws.pick(&NODE_SEEDS);
                let node = secret_key(seed).public();
                if draws.pick(&[true, false]) {
                    noted.insert(seed);
                    assert_eq!(
                        neighbors.up(node),
                        std::mem::take(&mut is_cut_off),
                        "case {case}, step {step}, seed {seed}, noted {noted:?}"
                    );
                } else {
                    neighbors.down(node);
                    is_cut_off |= noted.remove(&seed) && noted.is_empty();
                }
            }
        }
    }
}
