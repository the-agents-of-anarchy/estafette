//! How a relay goes down and comes back: the relay-loss wait of spec 3.8, after which a home relay that stayed disconnected leaves the relay map, and the looks at relays, one at a time at each.

use std::collections::BTreeMap;
use std::future::Future;
use std::time::Duration;

use iroh::endpoint::RelayStatus;
use iroh::{RelayUrl, TransportAddr};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::Instant;

use crate::clock::{MonotonicClock, before_deadline, later_by};
use crate::event::TransportEvent;
use crate::net::endpoint::NodeEndpoint;
use crate::net::relay_check::{RelayCheck, RelayFailure};
use crate::net::way_to_relays::WebProxy;

/// How long a home relay stays disconnected before it leaves the relay map (spec:778, spec:1010).
const RELAY_LOSS_WAIT: Duration = Duration::from_millis(500);

/// How long a look beside the loop waits for a relay, longer than the look before a rebind, so that a relay with a slow handshake is found too (points 3 and 6 of `spec/each-host-is-known-by-itself.md`).
pub(super) const LOOK_BESIDE_THE_LOOP_BOUND: Duration = Duration::from_secs(10);

/// What is said of a relay, and the moment it speaks of: an answer of the one it came at, a loss of the one it was seen at, a look that failed of the one it began at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RelayWord {
    pub(super) relay: RelayUrl,
    pub(super) moment: Instant,
    pub(super) says: RelaySaying,
}

/// What a word on a relay says of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RelaySaying {
    Answered,
    Lost,
    Failed(RelayFailure),
}

/// Asks the relay, through the web proxy where one is given, whether it answers as a relay before the clock reads the bound past now.
pub(super) fn look_at(
    relay: RelayUrl,
    web_proxy: Option<WebProxy>,
    check_relay: &RelayCheck,
    clock: &MonotonicClock,
    bound: Duration,
) -> impl Future<Output = RelayWord> + Send + 'static + use<> {
    let check_relay = RelayCheck::clone(check_relay);
    let clock = MonotonicClock::clone(clock);
    let began_at = clock.now();
    async move {
        let answer = before_deadline(
            &*clock,
            Some(later_by(began_at, bound)),
            check_relay(relay.clone(), web_proxy.as_ref()),
        )
        .await;
        match RelayFailure::of(answer.as_ref()) {
            None => RelayWord {
                relay,
                moment: clock.now(),
                says: RelaySaying::Answered,
            },
            Some(failure) => RelayWord {
                relay,
                moment: began_at,
                says: RelaySaying::Failed(failure),
            },
        }
    }
}

/// Records what each word of a look found at its relay.
pub(super) fn record_looks(endpoint: &NodeEndpoint, words: &[RelayWord]) {
    for word in words {
        let failure = match word.says {
            RelaySaying::Answered => None,
            RelaySaying::Failed(failure) => Some(failure),
            RelaySaying::Lost => continue,
        };
        endpoint.record(|transport| TransportEvent::RelayProbed {
            location: transport.locate(&TransportAddr::Relay(word.relay.clone())),
            failure,
        });
    }
}

/// One home relay and whether the endpoint is connected to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct HomeRelay {
    url: RelayUrl,
    connected: bool,
}

/// Each home relay iroh reports, with whether the endpoint is connected to it.
pub(super) fn home_relays(statuses: &[RelayStatus]) -> Vec<HomeRelay> {
    statuses
        .iter()
        .map(|status| HomeRelay {
            url: status.url().clone(),
            connected: status.is_connected(),
        })
        .collect()
}

/// When each lost home relay was seen lost, each due for removal the relay-loss wait after that.
#[derive(Default)]
pub(super) struct RelayLossWatch {
    seen_lost: BTreeMap<RelayUrl, Instant>,
}

impl RelayLossWatch {
    /// Starts the wait for each newly lost home relay and forgets each relay that is connected again or no longer home.
    pub(super) fn observe(&mut self, home: &[HomeRelay], now: Instant) {
        self.seen_lost.retain(|url, _| {
            home.iter()
                .any(|relay| relay.url == *url && !relay.connected)
        });
        for relay in home.iter().filter(|relay| !relay.connected) {
            self.seen_lost.entry(relay.url.clone()).or_insert(now);
        }
    }

    /// The earliest moment a lost home relay is due for removal.
    pub(super) fn next_deadline(&self) -> Option<Instant> {
        self.seen_lost
            .values()
            .min()
            .map(|seen| later_by(*seen, RELAY_LOSS_WAIT))
    }

    /// The loss of each home relay still disconnected whose wait is over at `now`, forgotten once returned.
    pub(super) fn lost_relays(&mut self, home: &[HomeRelay], now: Instant) -> Vec<RelayWord> {
        self.observe(home, now);
        let lost: Vec<RelayWord> = self
            .seen_lost
            .iter()
            .filter(|(_, seen)| later_by(**seen, RELAY_LOSS_WAIT) <= now)
            .map(|(url, seen)| RelayWord {
                relay: url.clone(),
                moment: *seen,
                says: RelaySaying::Lost,
            })
            .collect();
        for word in &lost {
            self.seen_lost.remove(&word.relay);
        }
        lost
    }
}

/// The looks under way at relays, at most one at each relay, each beside the loop and ended with this.
#[derive(Default)]
pub(super) struct RelayLooks {
    under_way: BTreeMap<RelayUrl, watch::Receiver<Option<RelayWord>>>,
    ending: JoinSet<RelayWord>,
}

impl RelayLooks {
    /// Begins the look at the relay, whatever others are under way, so that a relay that answers waits for no other's bound.
    pub(super) fn begin(
        &mut self,
        relay: RelayUrl,
        look: impl Future<Output = RelayWord> + Send + 'static,
    ) {
        let (found, awaited) = watch::channel(None);
        self.under_way.insert(relay, awaited);
        self.ending.spawn(async move {
            let word = look.await;
            found.send_replace(Some(word.clone()));
            word
        });
    }

    /// Whether a look at the relay is under way or has ended with its word not taken yet.
    pub(super) fn is_looked_at(&self, relay: &RelayUrl) -> bool {
        self.under_way.contains_key(relay)
    }

    /// What the look under way at the relay will find, for one who asks beside the loop and gets none when that look ends with nothing found, or none when no look is under way, one that has ended included.
    pub(super) fn word_awaited(
        &self,
        relay: &RelayUrl,
    ) -> Option<impl Future<Output = Option<RelayWord>> + Send + use<>> {
        let mut awaited = self
            .under_way
            .get(relay)
            .filter(|awaited| awaited.borrow().is_none())?
            .clone();
        Some(async move {
            awaited
                .wait_for(Option::is_some)
                .await
                .ok()
                .and_then(|word| word.clone())
        })
    }

    /// Waits for the next look to end and takes its word, or waits forever while none is under way.
    pub(super) async fn next_ended(&mut self) -> RelayWord {
        loop {
            match self.ending.join_next().await {
                Some(Ok(word)) => {
                    self.under_way.remove(&word.relay);
                    return word;
                }
                Some(Err(_failed)) => self.forget_looks_that_found_nothing(),
                None => std::future::pending().await,
            }
        }
    }

    /// Forgets each look that has ended with no word.
    fn forget_looks_that_found_nothing(&mut self) {
        self.under_way
            .retain(|_, awaited| awaited.has_changed().is_ok() || awaited.borrow().is_some());
    }
}

#[cfg(test)]
pub(in crate::node) mod tests {
    use super::*;
    use crate::node::known_hosts::tests::hosts_at;
    use crate::node::presence::tests::{
        HOST_SEED, LARGEST_STEP_MS, PROPERTY_CASES, RELAY_POOL, SPEC_RELAY_LOSS_WAIT, relay_url,
    };
    use crate::seeded_draws::Draws;
    use std::num::NonZeroU64;

    const STEPS_PER_CASE: u64 = 40;
    const HOME_RELAY_STATES: NonZeroU64 = NonZeroU64::new(3).unwrap();
    const CONNECTED_STATE: u64 = 1;

    /// A word on the relay that speaks of the moment.
    pub(in crate::node) fn word_on(
        relay: &RelayUrl,
        says: RelaySaying,
        moment: Instant,
    ) -> RelayWord {
        RelayWord {
            relay: relay.clone(),
            moment,
            says,
        }
    }

    /// What a look says that nothing answered in time.
    pub(in crate::node) const RAN_OUT: RelaySaying = RelaySaying::Failed(RelayFailure::TimedOut);

    fn drawn_home_relays(draws: &mut Draws) -> Vec<HomeRelay> {
        RELAY_POOL
            .iter()
            .filter_map(|relay| match draws.below(HOME_RELAY_STATES) {
                0 => None,
                state => Some(HomeRelay {
                    url: relay_url(relay),
                    connected: state == CONNECTED_STATE,
                }),
            })
            .collect()
    }

    /// Spec/each-host-is-known-by-itself.md, point 2: a loss speaks of the moment it was seen, so a relay that answered a look before the relay-loss wait ran out stays in use.
    #[test]
    fn each_host_is_known_by_itself_2_a_relay_that_answers_within_the_500_ms_after_its_loss_was_seen_stays_in_use()
     {
        let relay = relay_url(RELAY_POOL[0]);
        let known_hosts = hosts_at(&[(HOST_SEED, RELAY_POOL[0])]);
        let home = [HomeRelay {
            url: relay.clone(),
            connected: false,
        }];
        let mut watch = RelayLossWatch::default();
        let seen_lost = Instant::now();
        let answered = later_by(seen_lost, Duration::from_millis(200));
        let wait_over = later_by(seen_lost, SPEC_RELAY_LOSS_WAIT);

        watch.observe(&home, seen_lost);
        known_hosts.take_relay_word(&word_on(&relay, RelaySaying::Answered, answered), answered);
        let lost = watch.lost_relays(&home, wait_over);
        assert_eq!(lost.len(), 1);
        for word in &lost {
            known_hosts.take_relay_word(word, wait_over);
        }

        assert!(known_hosts.relays()[&relay].is_in_use);
    }

    #[test]
    fn spec_3_8_a_home_relay_is_removed_only_once_disconnected_for_the_relay_loss_wait_and_then_without_fail()
     {
        let origin = Instant::now();
        for case in 0..PROPERTY_CASES {
            let mut draws = Draws::seeded(case);
            let mut watch = RelayLossWatch::default();
            let mut lost_since: BTreeMap<RelayUrl, Instant> = BTreeMap::new();
            let mut last_removed: BTreeMap<RelayUrl, Instant> = BTreeMap::new();
            let mut now = origin;
            for step in 0..STEPS_PER_CASE {
                now += Duration::from_millis(draws.below(LARGEST_STEP_MS));
                let home = drawn_home_relays(&mut draws);
                lost_since.retain(|url, _| {
                    home.iter()
                        .any(|relay| relay.url == *url && !relay.connected)
                });
                for relay in home.iter().filter(|relay| !relay.connected) {
                    lost_since.entry(relay.url.clone()).or_insert(now);
                }
                if step % 2 == 0 {
                    watch.observe(&home, now);
                    continue;
                }
                let removed: Vec<RelayUrl> = watch
                    .lost_relays(&home, now)
                    .into_iter()
                    .map(|word| word.relay)
                    .collect();
                for url in &removed {
                    let since = lost_since[url];
                    let waited_from = last_removed
                        .get(url)
                        .map_or(since, |removed_at| since.max(*removed_at));
                    assert!(
                        now >= waited_from + SPEC_RELAY_LOSS_WAIT,
                        "case {case} step {step}"
                    );
                }
                for (url, since) in &lost_since {
                    let never_removed_since = last_removed
                        .get(url)
                        .is_none_or(|removed_at| removed_at < since);
                    if never_removed_since && now >= *since + SPEC_RELAY_LOSS_WAIT {
                        assert!(removed.contains(url), "case {case} step {step}");
                    }
                }
                for url in removed {
                    last_removed.insert(url, now);
                }
            }
        }
    }
}
