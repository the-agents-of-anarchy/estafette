use std::collections::{BTreeMap, BTreeSet};

use crate::discover::{BinarySocket, Pid};
use crate::whose::Membership;

/// Which servers of one session hold a name in a network, and which loss of a name the session is still to be told of.
#[derive(Debug, Default)]
pub struct HeldNames {
    standings: BTreeMap<Pid, Standing>,
    unheard_at_the_last_look: BTreeSet<Pid>,
}

/// How a server stood when it was last heard.
#[derive(Debug)]
enum Standing {
    HoldsAName,
    HoldsNone { untold_loss: Option<String> },
}

impl HeldNames {
    /// Takes what a server says of itself, keeping its sentence as a loss to tell of where it had a name and is kept from its network now.
    pub fn hear(&mut self, server: &BinarySocket, said: &Membership) {
        let had_a_name_or_has_a_loss_untold = match self.standings.get(&server.pid()) {
            None => server.was_started_with_a_name(),
            Some(Standing::HoldsAName) => true,
            Some(Standing::HoldsNone { untold_loss }) => untold_loss.is_some(),
        };
        let standing = match said {
            Membership::Joined { .. } | Membership::Joining { .. } => Standing::HoldsAName,
            Membership::NotJoined { .. } => Standing::HoldsNone {
                untold_loss: said
                    .what_keeps_it_out()
                    .filter(|_| had_a_name_or_has_a_loss_untold)
                    .map(str::to_owned),
            },
        };
        self.standings.insert(server.pid(), standing);
    }

    /// Hands a loss on where none of the servers that run holds a name and each has been heard or was silent at the look before, and counts every loss as told once that one was taken.
    pub fn tell_a_loss(
        &mut self,
        running: &[BinarySocket],
        is_taken: impl FnOnce(Pid, &str) -> bool,
    ) {
        let running: BTreeSet<Pid> = running.iter().map(BinarySocket::pid).collect();
        self.standings.retain(|pid, _| running.contains(pid));
        let unheard: BTreeSet<Pid> = running
            .into_iter()
            .filter(|pid| !self.standings.contains_key(pid))
            .collect();
        let is_all_heard = unheard.is_subset(&self.unheard_at_the_last_look);
        self.unheard_at_the_last_look = unheard;
        if is_all_heard
            && self
                .first_loss_beside_no_held_name()
                .is_some_and(|(pid, sentence)| is_taken(pid, sentence))
        {
            self.count_every_loss_as_told();
        }
    }

    /// The first loss not told of yet, none where a server holds a name.
    fn first_loss_beside_no_held_name(&self) -> Option<(Pid, &str)> {
        let mut first_loss = None;
        for (pid, standing) in &self.standings {
            match standing {
                Standing::HoldsAName => return None,
                Standing::HoldsNone { untold_loss } => {
                    first_loss = first_loss.or_else(|| Some((*pid, untold_loss.as_deref()?)));
                }
            }
        }
        first_loss
    }

    /// Leaves no loss to tell of.
    fn count_every_loss_as_told(&mut self) {
        for standing in self.standings.values_mut() {
            match standing {
                Standing::HoldsAName => {}
                Standing::HoldsNone { untold_loss } => *untold_loss = None,
            }
        }
    }
}
