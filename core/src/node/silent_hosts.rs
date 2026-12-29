//! How a host looks for the hosts it no longer hears, so that the two sides of a network that lost each other come together again (points 6 and 7 of `spec/each-host-is-known-by-itself.md`).

use std::collections::BTreeSet;

use iroh::{EndpointId, RelayUrl};

use super::known_hosts::KnownHosts;
use super::relay_loss::{
    LOOK_BESIDE_THE_LOOP_BOUND, RelayLooks, RelaySaying, RelayWord, look_at, record_looks,
};
use crate::clock::{MonotonicClock, world_deadline_reached};
use crate::net::endpoint::NodeEndpoint;
use crate::net::relay_check::RelayCheck;
use crate::net::way_to_relays::WebProxy;

/// The looks of a host at the relays of the other hosts it does not hear, made beside its loop and ended with this.
pub struct SilentHostSearch {
    host: EndpointId,
    web_proxy: Option<WebProxy>,
    check_relay: RelayCheck,
    clock: MonotonicClock,
    looks: RelayLooks,
}

impl SilentHostSearch {
    /// The search of the host on the endpoint, which goes to every relay the way that endpoint goes to its own.
    pub(crate) fn of_the_host_on(
        endpoint: &NodeEndpoint,
        own_relay: RelayUrl,
        check_relay: RelayCheck,
        clock: MonotonicClock,
    ) -> Self {
        Self {
            host: endpoint.endpoint().id(),
            web_proxy: endpoint.web_proxy_to(&BTreeSet::from([own_relay])),
            check_relay,
            clock,
            looks: RelayLooks::default(),
        }
    }

    /// Waits until the relay of other hosts that this one does not hear answers a look, and returns those hosts.
    pub(crate) async fn next_found(
        &mut self,
        known_hosts: &KnownHosts,
        endpoint: &NodeEndpoint,
    ) -> Vec<EndpointId> {
        loop {
            let next_look = known_hosts
                .next_look_for_a_silent_host(self.host, |relay| self.looks.is_looked_at(relay));
            tokio::select! {
                biased;
                word = self.looks.next_ended() => {
                    let found = self.hosts_found_by(&word, known_hosts, endpoint);
                    if !found.is_empty() {
                        return found;
                    }
                }
                () = world_deadline_reached(&*self.clock, next_look) => self.begin_due_looks(known_hosts),
            }
        }
    }

    /// Begins a look at the relay of every other host that is due to be looked for.
    fn begin_due_looks(&mut self, known_hosts: &KnownHosts) {
        let due =
            known_hosts.begin_looks_for_silent_hosts(self.host, self.clock.world_now(), |relay| {
                self.looks.is_looked_at(relay)
            });
        for relay in due {
            let look = look_at(
                relay.clone(),
                self.web_proxy.clone(),
                &self.check_relay,
                &self.clock,
                LOOK_BESIDE_THE_LOOP_BOUND,
            );
            self.looks.begin(relay, look);
        }
    }

    /// Judges the relay by the word of a look, recording what is new, and returns the hosts there that this one still does not hear, none where the relay did not answer.
    fn hosts_found_by(
        &self,
        word: &RelayWord,
        known_hosts: &KnownHosts,
        endpoint: &NodeEndpoint,
    ) -> Vec<EndpointId> {
        if known_hosts.take_relay_word(word, self.clock.now()) {
            record_looks(endpoint, std::slice::from_ref(word));
        }
        match word.says {
            RelaySaying::Answered => {
                known_hosts.silent_hosts_at(&word.relay, self.host, self.clock.world_now())
            }
            RelaySaying::Failed(_) | RelaySaying::Lost => Vec::new(),
        }
    }
}
