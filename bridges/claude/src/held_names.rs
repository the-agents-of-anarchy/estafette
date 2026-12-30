use std::collections::BTreeMap;

use crate::discover::{BinarySocket, Pid};
use crate::whose::Membership;

/// Which servers of one session hold a name in a network, by which the session is told once that it lost its own.
#[derive(Debug, Default)]
pub struct HeldNames {
    holds_a_name: BTreeMap<Pid, bool>,
}

impl HeldNames {
    /// Takes what a server says of itself, and gives its sentence where it held a name, is kept from its network now and no other server of the session holds one.
    pub fn sentence_of_a_loss<'told>(
        &mut self,
        server: &BinarySocket,
        said: &'told Membership,
    ) -> Option<&'told str> {
        let held_a_name = self
            .holds_a_name
            .get(&server.pid())
            .copied()
            .unwrap_or_else(|| server.was_started_with_a_name());
        let holds_a_name = match said {
            Membership::Joined { .. } | Membership::Joining { .. } => true,
            Membership::NotJoined { .. } => false,
        };
        self.holds_a_name.insert(server.pid(), holds_a_name);
        let is_left_without_a_name = !self.holds_a_name.values().any(|holds_a_name| *holds_a_name);
        said.what_keeps_it_out()
            .filter(|_| held_a_name && is_left_without_a_name)
    }

    /// Forgets every server that no longer runs.
    pub fn forget_except(&mut self, running: &[BinarySocket]) {
        self.holds_a_name
            .retain(|pid, _| running.iter().any(|server| server.pid() == *pid));
    }
}
