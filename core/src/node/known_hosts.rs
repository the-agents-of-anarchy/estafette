//! The known hosts of spec 3.8: the hosts the configuration names and the Infrastructure records that add or move them, kept with the network.

use std::collections::{BTreeSet, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use iroh::{EndpointAddr, EndpointId, RelayUrl, TransportAddr};
use tokio::time::Instant;

use super::addresses::{lookup_replaced_event, replace_lookup_entry};
use super::node_error::NodeError;
use super::payload_records::admission_record;
use super::relay_loss::{RelaySaying, RelayWord};
use crate::clock::{MILLIS_PER_SECOND, MonotonicClock, MonotonicTime, WorldInstant, later_by};
use crate::config::{Host, HostOrigin, NetworkConfig, UnixMillis, host_relay_url};
use crate::event::{ConfigurationRewrite, Event, GossipEvent, RunRecord, ShortId};
use crate::keeper::{Keeper, KeeperRefusal, KeeperVerb, answered};
use crate::keys::render_key_bytes;
use crate::net::endpoint::{KnownRelay, KnownRelays, NodeEndpoint};
use crate::net::relay_check::RelayFailure;
use crate::payload::{DescribedPayload, PayloadDropRule, ValidInfrastructure};
use crate::session_start::{HostsNotKept, NetworkKeeping};
use crate::wire;

/// How far ahead of this node's clock a host record's ts may be and still be held (spec:779, spec:1013).
const INFRASTRUCTURE_RECORD_FUTURE_BOUND_SECONDS: u64 = 300;

/// How often a host broadcasts its signed record.
pub const INFRASTRUCTURE_RECORD_INTERVAL: Duration = Duration::from_secs(5);

/// How long a node hears no record of a host before it counts as parted from that host: two of a host's record intervals.
pub(super) const PARTED_FROM_A_HOST_AFTER: Duration =
    INFRASTRUCTURE_RECORD_INTERVAL.saturating_mul(2);

/// The pause between the first look at a relay that is down and the second, each later pause twice as long as the one before up to the longest.
const FIRST_PAUSE_BETWEEN_LOOKS: Duration = Duration::from_secs(5);
/// The longest pause between two looks at a relay that is down.
const LONGEST_PAUSE_BETWEEN_LOOKS: Duration = Duration::from_secs(30);

/// The least time between two looks at once that changes of the member's own address bring.
const LOOKS_BROUGHT_BY_A_MOVE_INTERVAL: Duration = Duration::from_secs(5);

/// The time between two looks of a host for another it does not hear.
const LOOKS_FOR_A_SILENT_HOST_INTERVAL: Duration = Duration::from_secs(30);

/// What a node knows of one host: what the configuration keeps of it, its relay among that, when its record was last taken and when it was last looked for in the silence since, both in the world's time, so that a silence the machine slept through counts, and what the newest word on its relay told.
struct KnownHost {
    kept: Host,
    heard: Option<WorldInstant>,
    looked_for: Option<WorldInstant>,
    relay: RelayEntry,
}

/// Whether a relay is down, and the moment the newest word on it speaks of, none before the first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RelayEntry {
    state: RelayState,
    newest_word: Option<Instant>,
}

/// Whether a relay is in use, as it is until it is down, or down, as it is until it answers a look, with why the last look failed, if one did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RelayState {
    InUse,
    Down {
        next: NextLook,
        failure: Option<RelayFailure>,
    },
}

/// When a relay that is down is looked at next, and the pause from that look to the one after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NextLook {
    due: Instant,
    pause_after: Duration,
}

impl NextLook {
    /// The first look at a relay that went down, due at once.
    const fn first(now: Instant) -> Self {
        Self {
            due: now,
            pause_after: FIRST_PAUSE_BETWEEN_LOOKS,
        }
    }

    /// The look brought forward to the moment given, or as it was when due before.
    fn brought_to(self, moment: Instant) -> Self {
        Self {
            due: self.due.min(moment),
            ..self
        }
    }

    /// The look after this one, which begins now.
    fn after_this(self, now: Instant) -> Self {
        Self {
            due: later_by(now, self.pause_after),
            pause_after: self
                .pause_after
                .saturating_add(self.pause_after)
                .min(LONGEST_PAUSE_BETWEEN_LOOKS),
        }
    }
}

impl RelayEntry {
    /// The entry of a relay nothing was said of, in use.
    const UNSPOKEN_OF: Self = Self {
        state: RelayState::InUse,
        newest_word: None,
    };

    /// The entry once the word is taken now, as it was when the word speaks of an older moment than one taken before.
    fn told(self, word: &RelayWord, now: Instant) -> Self {
        if self.newest_word.is_some_and(|newest| word.moment < newest) {
            return self;
        }
        Self {
            state: self.state.after(word.says, now),
            newest_word: Some(word.moment),
        }
    }

    /// The entry with the next look at its relay due as `due` moves it, or as it was while the relay is in use.
    fn with_look_moved(self, due: impl FnOnce(NextLook) -> NextLook) -> Self {
        let state = match self.state {
            RelayState::InUse => RelayState::InUse,
            RelayState::Down { next, failure } => RelayState::Down {
                next: due(next),
                failure,
            },
        };
        Self { state, ..self }
    }
}

impl RelayState {
    /// The state after what a word says, taken now: a relay lost is looked at at once, one whose look failed after the first pause, and one that was down stays so until it answers.
    fn after(self, says: RelaySaying, now: Instant) -> Self {
        match (self, says) {
            (_, RelaySaying::Answered) => Self::InUse,
            (Self::InUse, RelaySaying::Lost) => Self::Down {
                next: NextLook::first(now),
                failure: None,
            },
            (Self::InUse, RelaySaying::Failed(failure)) => Self::Down {
                next: NextLook::first(now).after_this(now),
                failure: Some(failure),
            },
            (Self::Down { next, .. }, RelaySaying::Failed(failure)) => Self::Down {
                next,
                failure: Some(failure),
            },
            (Self::Down { .. }, RelaySaying::Lost) => self,
        }
    }

    /// Whether this state tells what the one before did not: a relay is back, or a look failed at one that was in use or had not failed for this cause.
    fn is_news_after(self, before: Self) -> bool {
        match self {
            Self::InUse => before != Self::InUse,
            Self::Down { failure, .. } => failure.is_some() && failure != before.last_failure(),
        }
    }

    /// Why the last look at a relay that is down failed, if one did.
    const fn last_failure(self) -> Option<RelayFailure> {
        match self {
            Self::InUse => None,
            Self::Down { failure, .. } => failure,
        }
    }

    /// When the relay is looked at next, none while it is in use.
    const fn next_look_due(self) -> Option<Instant> {
        match self {
            Self::InUse => None,
            Self::Down { next, .. } => Some(next.due),
        }
    }
}

impl KnownHost {
    /// The host of the configuration, not heard yet, its relay in use.
    const fn named(kept: Host) -> Self {
        Self {
            kept,
            heard: None,
            looked_for: None,
            relay: RelayEntry::UNSPOKEN_OF,
        }
    }

    /// When a node that listens since then counts as parted from this host, none for a host never heard by a node that does not listen yet.
    fn parted_at(&self, listening_since: Option<WorldInstant>) -> Option<WorldInstant> {
        self.heard.or(listening_since).map(parted_after)
    }

    /// The relay at which the host given, listening since then, looks for this one, and when it does next: once it is parted from it, and the interval after each look; none for the host itself, and none while a look is under way there.
    fn next_look_by(
        &self,
        host: EndpointId,
        listening_since: Option<WorldInstant>,
        is_looked_at: &impl Fn(&RelayUrl) -> bool,
    ) -> Option<(RelayUrl, WorldInstant)> {
        let KnownHostAddress { id, relay } = known_host_address(&self.kept).ok()?;
        if id == host || is_looked_at(&relay) {
            return None;
        }
        let parted_at = self.parted_at(listening_since)?;
        let due = self.looked_for.map_or(parted_at, |last| {
            last.later_by(LOOKS_FOR_A_SILENT_HOST_INTERVAL)
        });
        Some((relay, due))
    }

    /// Whether the relay is this host's.
    fn is_at(&self, relay: &RelayUrl) -> bool {
        host_relay_url(&self.kept.relay).is_some_and(|own| own == *relay)
    }
}

/// When a node that has heard nothing of a host since then counts as parted from it.
fn parted_after(silent_since: WorldInstant) -> WorldInstant {
    silent_since.later_by(PARTED_FROM_A_HOST_AFTER)
}

/// A known host's node id and relay, as the configuration names them.
pub struct KnownHostAddress {
    pub id: EndpointId,
    pub relay: RelayUrl,
}

/// The node id and relay of every host of the configuration, refusing a host whose id does not parse or whose relay is not an https URL within the wire's limit.
pub fn known_host_addresses(config: &NetworkConfig) -> Result<Vec<KnownHostAddress>, NodeError> {
    config
        .hosts
        .iter()
        .map(|host| {
            known_host_address(host).map_err(|_unparsed| NodeError::KnownHostInvalid {
                id: render_key_bytes(host.id.as_bytes()),
            })
        })
        .collect()
}

/// The part of a configured host that was refused: its node id when it does not parse, or its relay when the id did and the relay is not an https URL within the wire's limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostUnparsed {
    Id,
    Relay,
}

/// A configured host a rebind leaves out because its id does not parse or its relay is refused: its place in the configuration and that part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SkippedHost {
    pub index: usize,
    pub reason: HostUnparsed,
}

/// The host's node id and relay, or the part that does not parse or that the host relay rule refuses.
fn known_host_address(host: &Host) -> Result<KnownHostAddress, HostUnparsed> {
    Ok(KnownHostAddress {
        id: EndpointId::from_bytes(host.id.as_bytes()).map_err(|_unparsed| HostUnparsed::Id)?,
        relay: host_relay_url(&host.relay).ok_or(HostUnparsed::Relay)?,
    })
}

/// Gives each known host whose lookup entry holds no address its relay as its only address (spec 3.8), returning the cards it seeded.
pub fn seed_lookup_with_known_hosts(
    endpoint: &NodeEndpoint,
    hosts: &[KnownHostAddress],
) -> Vec<wire::WirePublicKey> {
    let mut seeded = Vec::new();
    for host in hosts {
        if endpoint.address_of(host.id).is_none() {
            endpoint.replace_address(EndpointAddr::from_parts(
                host.id,
                [TransportAddr::Relay(host.relay.clone())],
            ));
            seeded.push(wire::WirePublicKey::from(host.id));
        }
    }
    seeded
}

/// What a refusal of the hosts to be kept names in place of a file.
const THE_NETWORK_TO_KEEP: &str = "the network for the keeper";

/// Whether the record a node took is of a host it knew.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecordVerdict {
    FromKnownHost,
    FromNewHost,
}

/// What a record that a node took tells it: whether it knew the host, and whether the record ends a silence of its host long enough to part this node from it; since no payload of a member begins such a silence, what a member sends at its end cannot bring it back.
struct TakenRecord {
    verdict: RecordVerdict,
    ends_a_silence: bool,
}

/// The known hosts of spec 3.8, one entry for each from which all that judges a host is read, and where they are kept, shared by the presence loop and the stopping session.
pub struct KnownHosts {
    held: Mutex<HeldHosts>,
}

struct HeldHosts {
    secret: String,
    owner: String,
    hosts: Vec<KnownHost>,
    listening_since: Option<WorldInstant>,
    looks_brought_by_a_move: Option<Instant>,
    keeping: NetworkKeeping,
    newer_than_kept: bool,
    /// How often they were handed over to the keeper, each time with all that was handed over before.
    times_handed_over: u64,
    /// Whether the last save failed, which one that the keeper has not answered yet has not.
    last_save_failed: bool,
    /// The sentence of each failure told since a save succeeded.
    causes_told: HashSet<String>,
}
/// What taking a host's record and saving the known hosts work with, wherever they are kept.
pub struct SavesWith<'node> {
    /// The clock that a record is heard by and a keeper is given its time by.
    pub monotonic: &'node MonotonicClock,
    pub report: &'node RunRecord,
}

/// What the start of a save came to.
enum SaveBegun {
    /// The save is over, since no keeper has the network or the hosts make no text of one.
    Over(ConfigurationRewrite),
    /// The hosts are to be handed to the keeper, whose answer decides.
    ForTheKeeper(HandingOver),
}

/// The known hosts on their way to the keeper, by the text of their network.
struct HandingOver {
    keeper: Keeper,
    text: String,
    /// Which handing over of its session this is, the last one deciding.
    number: u64,
}

impl KnownHosts {
    /// The known hosts as the configuration names them, kept where it is.
    pub(super) fn new(config: NetworkConfig, keeping: NetworkKeeping) -> Self {
        let NetworkConfig {
            secret,
            owner,
            hosts,
        } = config;
        Self {
            held: Mutex::new(HeldHosts {
                secret,
                owner,
                hosts: hosts.into_iter().map(KnownHost::named).collect(),
                listening_since: None,
                looks_brought_by_a_move: None,
                keeping,
                newer_than_kept: false,
                times_handed_over: 0,
                last_save_failed: false,
                causes_told: HashSet::new(),
            }),
        }
    }

    /// The hosts held, locked for one operation.
    fn held(&self) -> MutexGuard<'_, HeldHosts> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether no host is known.
    pub(super) fn is_empty(&self) -> bool {
        self.held().hosts.is_empty()
    }

    /// The node id and relay of every known host whose id parses and whose relay is an https URL within the wire's limit.
    pub(super) fn addresses(&self) -> Vec<KnownHostAddress> {
        self.held()
            .hosts
            .iter()
            .filter_map(|host| known_host_address(&host.kept).ok())
            .collect()
    }

    /// Every configured host a rebind leaves out because its id does not parse or its relay is refused.
    pub(super) fn skipped(&self) -> Vec<SkippedHost> {
        self.held()
            .hosts
            .iter()
            .enumerate()
            .filter_map(|(index, host)| {
                known_host_address(&host.kept)
                    .err()
                    .map(|reason| SkippedHost { index, reason })
            })
            .collect()
    }

    /// The relay of every known host, whether it is in use and whose it is, the first host's where several have one.
    pub(super) fn relays(&self) -> KnownRelays {
        let mut relays = KnownRelays::new();
        for host in &self.held().hosts {
            if let Ok(KnownHostAddress { id, relay }) = known_host_address(&host.kept) {
                relays.entry(relay).or_insert_with(|| KnownRelay {
                    host: ShortId::from(id),
                    is_in_use: host.relay.state == RelayState::InUse,
                });
            }
        }
        relays
    }

    /// Takes a word on a relay, an older one than the newest taken changing nothing, and returns whether it told something new of a known host's relay.
    pub(super) fn take_relay_word(&self, word: &RelayWord, now: Instant) -> bool {
        self.held().take_relay_word(word, now)
    }

    /// Brings the next look at each relay that is down to now since the member's own address changed, or to the interval after the last looks that a change brought.
    pub(super) fn own_address_changed(&self, now: Instant) {
        self.held().bring_looks_after_a_move(now);
    }

    /// When a relay that is down and has no look under way is looked at next, none while there is no such relay.
    pub(super) fn next_look_due(
        &self,
        is_looked_at: impl Fn(&RelayUrl) -> bool,
    ) -> Option<Instant> {
        self.held()
            .looks_to_come(is_looked_at)
            .map(|(_relay, due)| due)
            .min()
    }

    /// Every relay whose look is due and that has none under way, each look beginning now.
    pub(super) fn begin_due_looks(
        &self,
        now: Instant,
        is_looked_at: impl Fn(&RelayUrl) -> bool,
    ) -> BTreeSet<RelayUrl> {
        let mut held = self.held();
        let due: BTreeSet<RelayUrl> = held
            .looks_to_come(is_looked_at)
            .filter(|(_relay, due)| *due <= now)
            .map(|(relay, _due)| relay)
            .collect();
        for relay in &due {
            held.change_relay(relay, |entry| {
                entry.with_look_moved(|next| next.after_this(now))
            });
        }
        due
    }

    /// Notes that this node listens to the network from now on, or has since it was first told so, from when the silence of a host never heard counts.
    pub(crate) fn listen_from(&self, now: WorldInstant) {
        self.held().listening_since.get_or_insert(now);
    }

    /// When the host next looks for another it does not hear, none while a look is under way at the relay of each.
    pub(super) fn next_look_for_a_silent_host(
        &self,
        host: EndpointId,
        is_looked_at: impl Fn(&RelayUrl) -> bool,
    ) -> Option<WorldInstant> {
        let held = self.held();
        held.hosts
            .iter()
            .filter_map(|other| other.next_look_by(host, held.listening_since, &is_looked_at))
            .map(|(_relay, due)| due)
            .min()
    }

    /// The relay of every other host that the host is due to look for and at which no look is under way, each look beginning now.
    pub(super) fn begin_looks_for_silent_hosts(
        &self,
        host: EndpointId,
        now: WorldInstant,
        is_looked_at: impl Fn(&RelayUrl) -> bool,
    ) -> BTreeSet<RelayUrl> {
        let mut held = self.held();
        let listening_since = held.listening_since;
        held.hosts
            .iter_mut()
            .filter_map(|other| {
                let (relay, due) = other.next_look_by(host, listening_since, &is_looked_at)?;
                (due <= now).then(|| {
                    other.looked_for = Some(now);
                    relay
                })
            })
            .collect()
    }

    /// Every other host at the relay that the host is parted from.
    pub(super) fn silent_hosts_at(
        &self,
        relay: &RelayUrl,
        host: EndpointId,
        now: WorldInstant,
    ) -> Vec<EndpointId> {
        let held = self.held();
        held.hosts
            .iter()
            .filter(|other| {
                other
                    .parted_at(held.listening_since)
                    .is_some_and(|parted_at| parted_at <= now)
            })
            .filter_map(|other| known_host_address(&other.kept).ok())
            .filter(|other| other.id != host && other.relay == *relay)
            .map(|other| other.id)
            .collect()
    }

    /// Applies the Infrastructure rows of spec 3.8 but for the relay map, which follows the known hosts, recording whether the record was taken and returning whether it ends a silence of its host: holds a record newer than its host's last, points the lookup at its address, and saves a host not known before or what an earlier save failed to keep, on a task of its own where a keeper has it, recording a save that failed.
    pub(crate) fn take_infrastructure(
        self: &Arc<Self>,
        valid: &ValidInfrastructure,
        now_ms: u64,
        endpoint: &NodeEndpoint,
        saves_with: &SavesWith<'_>,
    ) -> bool {
        let &SavesWith { monotonic, report } = saves_with;
        let admitted = self.held().take_record(valid, now_ms, &**monotonic);
        report(admission_record(
            valid.record().facts(),
            None,
            admitted.as_ref().err().copied(),
        ));
        let Ok(taken) = admitted else {
            return false;
        };
        replace_lookup_entry(endpoint, &valid.record().host, &valid.record().addr);
        if let Some(event) = lookup_replaced_event(endpoint, &valid.record().host, None) {
            report(event);
        }
        let is_save_due =
            taken.verdict == RecordVerdict::FromNewHost || self.held().last_save_failed;
        if is_save_due {
            let begun = self.held().begin_save(&**report);
            match begun {
                SaveBegun::Over(_rewrite) => {}
                SaveBegun::ForTheKeeper(handing_over) => {
                    let known_hosts = Arc::clone(self);
                    let monotonic = Arc::clone(monotonic);
                    let report = Arc::clone(report);
                    tokio::spawn(async move {
                        known_hosts
                            .hand_over(handing_over, &*monotonic, &*report)
                            .await
                    });
                }
            }
        }
        taken.ends_a_silence
    }

    /// Hands the known hosts to the keeper, a record held meanwhile staying newer than the kept one, and records where they could not be kept or the keeper was given up before its answer, unless they were handed over again since, which then decides.
    async fn hand_over(
        &self,
        handing_over: HandingOver,
        monotonic: &dyn MonotonicTime,
        report: &(dyn Fn(Event) + Send + Sync),
    ) -> ConfigurationRewrite {
        let HandingOver {
            keeper,
            text,
            number,
        } = handing_over;
        let keeping = Box::pin(keeper.keep_network(&text, monotonic));
        let kept = answered(KeeperVerb::KeepNetwork, keeping, |refusal| {
            self.held().refused_by_the_keeper(number, refusal, report);
        })
        .await;
        match kept {
            Some(()) => {
                self.held().kept_by_the_keeper(number);
                ConfigurationRewrite::Saved
            }
            None => ConfigurationRewrite::Failed,
        }
    }

    /// Keeps the known hosts with the network only when a held record is newer than the kept one (spec 3.3), recording a save that failed, and returns what became of them.
    pub(crate) async fn save_if_newer_than_kept(
        &self,
        SavesWith { monotonic, report }: SavesWith<'_>,
    ) -> ConfigurationRewrite {
        let begun = {
            let mut held = self.held();
            if held.newer_than_kept {
                held.begin_save(&**report)
            } else {
                SaveBegun::Over(ConfigurationRewrite::NotNeeded)
            }
        };
        match begun {
            SaveBegun::Over(rewrite) => rewrite,
            SaveBegun::ForTheKeeper(handing_over) => {
                self.hand_over(handing_over, &**monotonic, &**report).await
            }
        }
    }
}

impl HeldHosts {
    /// Holds the relay and `ts` of a record newer than the newest held for its host and within the future bound, adding a host never known before, notes the host heard now, and brings the next look at its relay at once where that is down and the host was not heard for the parting silence; or names the rule that drops the record.
    fn take_record(
        &mut self,
        valid: &ValidInfrastructure,
        now_ms: u64,
        clock: &dyn MonotonicTime,
    ) -> Result<TakenRecord, PayloadDropRule> {
        let record = valid.record();
        refuse_past_future_bound(record.ts, now_ms)?;
        let heard = clock.world_now();
        let known = self.hosts.iter().find(|host| host.kept.id == record.host);
        let ends_a_silence = self
            .parted_at(known)
            .is_some_and(|parted_at| heard >= parted_at);
        let is_heard_anew = known.is_none_or(|host| host.heard.is_none()) || ends_a_silence;
        let relay = self.relay_entry(valid.relay()).with_look_moved(|next| {
            if is_heard_anew {
                next.brought_to(clock.now())
            } else {
                next
            }
        });
        let kept_heard = UnixMillis(now_ms);
        let verdict = match self
            .hosts
            .iter_mut()
            .find(|host| host.kept.id == record.host)
        {
            None => {
                self.hosts.push(KnownHost {
                    kept: learned_host(record.host, record.relay.as_str(), record.ts, kept_heard),
                    heard: Some(heard),
                    looked_for: None,
                    relay,
                });
                RecordVerdict::FromNewHost
            }
            Some(host) => {
                move_known_host(&mut host.kept, record.relay.as_str(), record.ts, kept_heard)?;
                host.heard = Some(heard);
                host.looked_for = None;
                RecordVerdict::FromKnownHost
            }
        };
        self.change_relay(valid.relay(), |_before| relay);
        self.newer_than_kept = true;
        Ok(TakenRecord {
            verdict,
            ends_a_silence,
        })
    }

    /// When this node counts as parted from the host a record speaks of, one not known before being as silent as one never heard, but none where this node knew no host at all.
    fn parted_at(&self, known: Option<&KnownHost>) -> Option<WorldInstant> {
        match known {
            Some(host) => host.parted_at(self.listening_since),
            None if self.hosts.is_empty() => None,
            None => self.listening_since.map(parted_after),
        }
    }

    /// The entry of the relay, in use where no known host has it.
    fn relay_entry(&self, relay: &RelayUrl) -> RelayEntry {
        self.hosts
            .iter()
            .find(|host| host.is_at(relay))
            .map_or(RelayEntry::UNSPOKEN_OF, |host| host.relay)
    }

    /// Has the entry of the relay become another, alike for every host that has it.
    fn change_relay(&mut self, relay: &RelayUrl, becomes: impl FnOnce(RelayEntry) -> RelayEntry) {
        let entry = becomes(self.relay_entry(relay));
        for host in self.hosts.iter_mut().filter(|host| host.is_at(relay)) {
            host.relay = entry;
        }
    }

    /// Takes the word on a relay, returning whether it told something new of a known host's relay.
    fn take_relay_word(&mut self, word: &RelayWord, now: Instant) -> bool {
        let before = self.relay_entry(&word.relay);
        let entry = before.told(word, now);
        self.change_relay(&word.relay, |_before| entry);
        self.hosts.iter().any(|host| host.is_at(&word.relay))
            && entry.state.is_news_after(before.state)
    }

    /// Brings the look at each relay that is down to now, or to the interval after the last ones brought so, those still to come included.
    fn bring_looks_after_a_move(&mut self, now: Instant) {
        let relays_down: BTreeSet<RelayUrl> = self
            .looks_to_come(|_relay| false)
            .map(|(relay, _due)| relay)
            .collect();
        if relays_down.is_empty() {
            return;
        }
        let brought_to = match self.looks_brought_by_a_move {
            Some(to_come) if to_come > now => to_come,
            Some(last) => later_by(last, LOOKS_BROUGHT_BY_A_MOVE_INTERVAL).max(now),
            None => now,
        };
        self.looks_brought_by_a_move = Some(brought_to);
        for relay in &relays_down {
            self.change_relay(relay, |entry| {
                entry.with_look_moved(|next| next.brought_to(brought_to))
            });
        }
    }

    /// Every relay that is down and has no look under way, with when it is looked at next, once for each host that has it.
    fn looks_to_come(
        &self,
        is_looked_at: impl Fn(&RelayUrl) -> bool,
    ) -> impl Iterator<Item = (RelayUrl, Instant)> {
        self.hosts
            .iter()
            .filter_map(|host| {
                host_relay_url(&host.kept.relay).zip(host.relay.state.next_look_due())
            })
            .filter(move |(relay, _due)| !is_looked_at(relay))
    }

    /// The configuration of the network with the hosts as they are known now.
    fn config(&self) -> NetworkConfig {
        NetworkConfig {
            secret: self.secret.clone(),
            owner: self.owner.clone(),
            hosts: self.hosts.iter().map(|host| host.kept.clone()).collect(),
        }
    }

    /// Begins to keep the known hosts with the network (spec 3.3), recording hosts that make no text of one.
    fn begin_save(&mut self, report: &(dyn Fn(Event) + Send + Sync)) -> SaveBegun {
        match &self.keeping {
            NetworkKeeping::InThisProcessAlone => {
                self.newer_than_kept = false;
                SaveBegun::Over(ConfigurationRewrite::NotNeeded)
            }
            NetworkKeeping::AtAKeeper(keeper) => {
                match self.config().validated_text(Path::new(THE_NETWORK_TO_KEEP)) {
                    Ok(text) => {
                        self.newer_than_kept = false;
                        self.last_save_failed = false;
                        self.times_handed_over = self.times_handed_over.saturating_add(1);
                        SaveBegun::ForTheKeeper(HandingOver {
                            keeper: keeper.clone(),
                            text,
                            number: self.times_handed_over,
                        })
                    }
                    Err(refusal) => {
                        self.failed_to_save(HostsNotKept::NotWritten(refusal), report);
                        SaveBegun::Over(ConfigurationRewrite::Failed)
                    }
                }
            }
        }
    }

    /// Notes a save that succeeded, after which every cause is told anew.
    fn saved(&mut self) {
        self.last_save_failed = false;
        self.causes_told.clear();
    }

    /// Notes that the keeper kept what the handing over of the number brought it, which only the last one decides.
    fn kept_by_the_keeper(&mut self, number: u64) {
        if number == self.times_handed_over {
            self.saved();
        }
    }

    /// Notes that the keeper did not keep what the handing over of the number brought it, which only the last one decides, and records a cause not told since a save succeeded.
    fn refused_by_the_keeper(
        &mut self,
        number: u64,
        refusal: KeeperRefusal,
        report: &(dyn Fn(Event) + Send + Sync),
    ) {
        if number != self.times_handed_over {
            return;
        }
        self.newer_than_kept = true;
        self.failed_to_save(HostsNotKept::AtTheKeeper(refusal), report);
    }

    /// Notes a save that failed, and records a cause not told since one succeeded.
    fn failed_to_save(&mut self, cause: HostsNotKept, report: &(dyn Fn(Event) + Send + Sync)) {
        self.last_save_failed = true;
        if self.causes_told.insert(cause.to_string()) {
            report(GossipEvent::KnownHostsNotSaved(cause).into());
        }
    }
}

/// Refuses a record whose ts is further ahead of the clock than the future bound allows.
const fn refuse_past_future_bound(record_ts: u64, now_ms: u64) -> Result<(), PayloadDropRule> {
    let latest_accepted_ts =
        seconds_of(now_ms).saturating_add(INFRASTRUCTURE_RECORD_FUTURE_BOUND_SECONDS);
    if record_ts > latest_accepted_ts {
        Err(PayloadDropRule::RecordPastFutureBound)
    } else {
        Ok(())
    }
}

/// The host a record from a host never known before adds, heard now.
fn learned_host(id: wire::WirePublicKey, relay: &str, ts: u64, heard: UnixMillis) -> Host {
    Host {
        id,
        relay: relay.to_owned(),
        ts: Some(ts),
        origin: HostOrigin::Learned { heard },
    }
}

/// Moves a known host to the relay and ts of a record newer than its own, or names the rule that drops the record.
fn move_known_host(
    host: &mut Host,
    relay: &str,
    ts: u64,
    heard: UnixMillis,
) -> Result<(), PayloadDropRule> {
    if host.ts.is_some_and(|held| ts <= held) {
        return Err(PayloadDropRule::RecordNotNewerThanHeld);
    }
    host.ts = Some(ts);
    relay.clone_into(&mut host.relay);
    if let HostOrigin::Learned { heard: held_heard } = &mut host.origin {
        *held_heard = heard;
    }
    Ok(())
}

/// Whole seconds in a span of milliseconds.
const fn seconds_of(milliseconds: u64) -> u64 {
    milliseconds / MILLIS_PER_SECOND
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::node::presence::tests::{
        FIRST_SEED, FROZEN_CLOCK_MS, HOST_RELAY, HOST_SEED, OWNER_SEED, PROPERTY_CASES,
        SECOND_HOST_RELAY, SECOND_HOST_SEED, bind, config_with_hosts, infrastructure_of, keys,
        relay_url,
    };
    use crate::node::relay_loss::tests::{RAN_OUT, word_on};
    use crate::payload::OpenedPayload;
    use crate::seeded_draws::Draws;
    use crate::test_clocks::{StandingClock, runtime_clock};
    use crate::test_waits::{record_dropping_every_event, secret_key};
    use std::num::NonZeroU64;
    use std::path::PathBuf;

    const SAVES_OF_A_DRAWN_SEQUENCE: u32 = 24;
    const NOT_A_NODE_ID_BYTE: u8 = 2;
    const NOT_A_NODE_ID: wire::WirePublicKey =
        wire::WirePublicKey::from_bytes([NOT_A_NODE_ID_BYTE; crate::crypto::KEY_LEN]);
    const NOT_A_RELAY_URL: &str = "not a relay url";
    const PLAIN_HTTP_RELAY: &str = "http://relay-plain.estafette.invalid/";
    const SPEC_REFUSAL_ACCEPTED: &str =
        "64 lowercase hexadecimal characters and a relay of an https URL of at most 128 bytes";

    /// The host of the seed as the known hosts hold it.
    pub(in crate::node) fn host_held(known_hosts: &KnownHosts, host_seed: u8) -> Option<Host> {
        let id = wire::WirePublicKey::from(secret_key(host_seed).public());
        known_hosts
            .held()
            .hosts
            .iter()
            .map(|host| host.kept.clone())
            .find(|host| host.id == id)
    }

    /// The host's record as a member opens it from the topic.
    pub(in crate::node) fn opened_record(
        host_seed: u8,
        relay: &str,
        ts: u64,
    ) -> Result<OpenedPayload, crate::payload::PayloadRefusal> {
        crate::payload::open_described_payload(
            &keys(),
            &secret_key(OWNER_SEED).public(),
            &sealed_record(host_seed, relay, ts),
        )
    }

    fn sealed_record(host_seed: u8, relay: &str, ts: u64) -> Vec<u8> {
        crate::payload::seal_payload(
            &keys(),
            &secret_key(host_seed),
            infrastructure_of(host_seed, relay, ts),
        )
        .unwrap()
    }

    fn valid_record(opened: OpenedPayload) -> ValidInfrastructure {
        match opened {
            OpenedPayload::Infrastructure(valid) => valid,
            OpenedPayload::Presence(_)
            | OpenedPayload::Departure(_)
            | OpenedPayload::Unreachable(_)
            | OpenedPayload::PresenceRequest(_) => panic!("an infrastructure record was sealed"),
        }
    }

    /// Spec 3.5 and 3.8: a configuration with a host whose id or relay does not parse refuses the start, naming the host by its configured id.
    #[test]
    fn spec_3_8_a_configured_host_that_does_not_parse_refuses_the_start_with_one_text_for_either_part()
     {
        let live_id = wire::WirePublicKey::from(secret_key(HOST_SEED).public());
        let unparsed_id = Host {
            id: NOT_A_NODE_ID,
            relay: HOST_RELAY.to_owned(),
            ts: None,
            origin: HostOrigin::Configured,
        };
        let unparsed_relay = Host {
            id: live_id,
            relay: NOT_A_RELAY_URL.to_owned(),
            ts: None,
            origin: HostOrigin::Configured,
        };

        let refusals: Vec<String> = [unparsed_id, unparsed_relay]
            .into_iter()
            .map(|host| {
                known_host_addresses(&config_with_hosts(vec![host]))
                    .err()
                    .unwrap()
                    .to_string()
            })
            .collect();

        assert_eq!(
            refusals,
            [
                format!(
                    "known host {} needs a node id of {SPEC_REFUSAL_ACCEPTED}",
                    render_key_bytes(NOT_A_NODE_ID.as_bytes())
                ),
                format!(
                    "known host {} needs a node id of {SPEC_REFUSAL_ACCEPTED}",
                    render_key_bytes(live_id.as_bytes())
                ),
            ]
        );
    }

    /// Spec 3.5, 3.8 and D51: a configured host whose relay is plain http refuses the start with the text of a host whose relay does not parse.
    #[test]
    fn spec_d51_a_configured_host_with_a_plain_http_relay_refuses_the_start_as_an_unparsed_relay() {
        let host = Host {
            id: wire::WirePublicKey::from(secret_key(HOST_SEED).public()),
            relay: PLAIN_HTTP_RELAY.to_owned(),
            ts: None,
            origin: HostOrigin::Configured,
        };

        let refusal = known_host_addresses(&config_with_hosts(vec![host.clone()]))
            .err()
            .unwrap()
            .to_string();

        assert_eq!(
            refusal,
            format!(
                "known host {} needs a node id of {SPEC_REFUSAL_ACCEPTED}",
                render_key_bytes(host.id.as_bytes())
            )
        );
    }

    /// Spec 3.5, 3.8 and the wire's relay limit: a configured host whose relay is past the limit refuses the start with the text of a host whose relay does not parse.
    #[test]
    fn spec_3_8_a_configured_host_with_an_over_length_relay_refuses_the_start_as_an_unparsed_relay()
    {
        let host = Host {
            id: wire::WirePublicKey::from(secret_key(HOST_SEED).public()),
            relay: format!("https://{}/", "r".repeat(wire::MAX_RELAY_URL_BYTES)),
            ts: None,
            origin: HostOrigin::Configured,
        };

        let refusal = known_host_addresses(&config_with_hosts(vec![host.clone()]))
            .err()
            .unwrap()
            .to_string();

        assert_eq!(
            refusal,
            format!(
                "known host {} needs a node id of {SPEC_REFUSAL_ACCEPTED}",
                render_key_bytes(host.id.as_bytes())
            )
        );
    }

    /// Saves on the runtime's own clock, telling the record.
    fn saving(report: &RunRecord) -> SavesWith<'_> {
        SavesWith {
            monotonic: runtime_clock(),
            report,
        }
    }

    /// Spec 3.8: a host learned from its record is held under its key rendered as 64 lowercase hexadecimal characters.
    #[tokio::test]
    async fn spec_3_8_a_host_learned_from_its_record_is_held_under_its_key_in_lowercase_hexadecimal()
     {
        let endpoint = bind(FIRST_SEED).await;
        let record = valid_record(
            opened_record(HOST_SEED, HOST_RELAY, FROZEN_CLOCK_MS / MILLIS_PER_SECOND).unwrap(),
        );
        let known_hosts = Arc::new(KnownHosts::new(
            config_with_hosts(Vec::new()),
            NetworkKeeping::InThisProcessAlone,
        ));

        known_hosts.take_infrastructure(
            &record,
            FROZEN_CLOCK_MS,
            &endpoint,
            &saving(&record_dropping_every_event()),
        );

        let held: Vec<wire::WirePublicKey> = known_hosts
            .held()
            .hosts
            .iter()
            .map(|host| host.kept.id)
            .collect();
        assert_eq!(
            held,
            [wire::WirePublicKey::from(secret_key(HOST_SEED).public())]
        );
    }

    /// What a session told of its saves, one line each.
    #[derive(Default)]
    struct Told(Arc<Mutex<Vec<String>>>);

    impl Told {
        fn report(&self) -> RunRecord {
            let lines = Arc::clone(&self.0);
            Arc::new(move |event| lines.lock().unwrap().extend(event.run_record_line()))
        }

        fn lines(&self) -> Vec<String> {
            self.0.lock().unwrap().clone()
        }
    }

    /// Spec 3.3: over drawn sequences of answers of a keeper, each cause is told once until the keeper has kept the hosts, and anew after that.
    #[test]
    fn spec_3_3_each_cause_of_a_keeper_is_told_once_until_it_has_kept_the_hosts() {
        const DRAWN_ANSWERS: [Option<&str>; 3] =
            [None, Some("The safe is full."), Some("The safe is closed.")];
        for case in 0..PROPERTY_CASES {
            let mut draws = Draws::seeded(case);
            let known_hosts = KnownHosts::new(
                config_with_hosts(Vec::new()),
                NetworkKeeping::AtAKeeper(Keeper::at(PathBuf::from("/scripted/keeper"))),
            );
            let mut causes_told = HashSet::new();
            for save in 0..SAVES_OF_A_DRAWN_SEQUENCE {
                let answer = draws.pick(&DRAWN_ANSWERS);
                let told = Told::default();

                let begun = known_hosts.held().begin_save(&*told.report());
                let SaveBegun::ForTheKeeper(HandingOver { number, .. }) = begun else {
                    panic!("case {case}, save {save}: the hosts went to no keeper");
                };
                let is_due = if let Some(cause) = answer {
                    known_hosts.held().refused_by_the_keeper(
                        number,
                        KeeperRefusal::Refused(cause.to_owned()),
                        &*told.report(),
                    );
                    causes_told.insert(cause)
                } else {
                    known_hosts.held().kept_by_the_keeper(number);
                    causes_told.clear();
                    false
                };

                assert_eq!(
                    told.lines().len(),
                    usize::from(is_due),
                    "case {case}, save {save}: {answer:?}"
                );
            }
        }
    }

    /// spec/session-from-what-it-is-handed.md, decision 3: a network served from memory has no file, so a host learned and the end of the session write nothing and tell of no failure.
    #[tokio::test]
    async fn session_from_what_it_is_handed_decision_3_a_host_learned_by_a_network_in_memory_is_held_and_never_saved()
     {
        let endpoint = bind(FIRST_SEED).await;
        let known_hosts = Arc::new(KnownHosts::new(
            config_with_hosts(Vec::new()),
            NetworkKeeping::InThisProcessAlone,
        ));
        let told = Arc::new(Mutex::new(Vec::new()));
        let telling = Arc::clone(&told);
        let record: RunRecord = Arc::new(move |event| {
            telling.lock().unwrap().extend(event.run_record_line());
        });
        let first_ts = FROZEN_CLOCK_MS / MILLIS_PER_SECOND;

        for ts in [first_ts, first_ts + 1] {
            known_hosts.take_infrastructure(
                &valid_record(opened_record(HOST_SEED, HOST_RELAY, ts).unwrap()),
                FROZEN_CLOCK_MS,
                &endpoint,
                &saving(&record),
            );
        }
        let rewrite = known_hosts.save_if_newer_than_kept(saving(&record)).await;

        assert_eq!(*told.lock().unwrap(), Vec::<String>::new());
        assert!(!known_hosts.is_empty());
        assert_eq!(rewrite, ConfigurationRewrite::NotNeeded);
    }

    /// Spec/each-host-is-known-by-itself.md, points 2 and 3: the first record of a host after 10 seconds without any brings the next look at its relay to now, a host never heard before included; no other record does, and none puts the relay back.
    #[tokio::test]
    async fn each_host_is_known_by_itself_3_the_first_record_of_a_host_after_10_s_without_any_brings_the_next_look_and_no_other_does()
     {
        let endpoint = bind(FIRST_SEED).await;
        let known_hosts = hosts_at(&[(HOST_SEED, HOST_RELAY)]);
        let relay = relay_url(HOST_RELAY);
        let clock = StandingClock::standing_now();
        let first_ts = FROZEN_CLOCK_MS / MILLIS_PER_SECOND;
        let brings_a_look = |seconds_later, seed, ts| {
            clock.move_forward(Duration::from_secs(seconds_later));
            known_hosts.take_infrastructure(
                &valid_record(opened_record(seed, HOST_RELAY, ts).unwrap()),
                FROZEN_CLOCK_MS,
                &endpoint,
                &SavesWith {
                    monotonic: &clock.monotonic(),
                    ..saving(&record_dropping_every_event())
                },
            );
            assert!(!known_hosts.relays()[&relay].is_in_use);
            !known_hosts
                .begin_due_looks(clock.now(), |_relay| false)
                .is_empty()
        };
        for pause in SPEC_PAUSES_BETWEEN_LOOKS_S {
            known_hosts.take_relay_word(&word_on(&relay, RAN_OUT, clock.now()), clock.now());
            clock.move_forward(Duration::from_secs(pause));
            known_hosts.begin_due_looks(clock.now(), |_relay| false);
        }

        let brought: Vec<bool> = [
            (1, HOST_SEED, first_ts),
            (5, HOST_SEED, first_ts + 1),
            (1, HOST_SEED, first_ts + 1),
            (1, SECOND_HOST_SEED, first_ts),
            (3, HOST_SEED, first_ts + 2),
            (10, HOST_SEED, first_ts + 2),
            (0, HOST_SEED, first_ts + 3),
        ]
        .into_iter()
        .map(|(seconds_later, seed, ts)| brings_a_look(seconds_later, seed, ts))
        .collect();

        assert_eq!(brought, [true, false, false, true, false, false, true]);
    }

    /// Spec/each-host-is-known-by-itself.md, point 3: a change of the own address brings the next look at a relay that is down to now, or to 5 seconds after the last look brought so, however many changes come before that.
    #[test]
    fn each_host_is_known_by_itself_3_a_change_of_the_own_address_brings_the_next_look_no_oftener_than_every_5_s()
     {
        const SPEC_BROUGHT_BY_A_MOVE_INTERVAL_S: u64 = 5;
        let known_hosts = hosts_at(&[(HOST_SEED, HOST_RELAY)]);
        let relay = relay_url(HOST_RELAY);
        let went_down = Instant::now();
        let seconds_in = |seconds| later_by(went_down, Duration::from_secs(seconds));
        let next_look = || known_hosts.next_look_due(|_relay| false);
        known_hosts.own_address_changed(went_down);
        assert_eq!(next_look(), None);
        known_hosts.take_relay_word(&word_on(&relay, RAN_OUT, went_down), went_down);

        known_hosts.own_address_changed(seconds_in(1));
        assert_eq!(next_look(), Some(seconds_in(1)));
        known_hosts.begin_due_looks(seconds_in(1), |_relay| false);

        for changed_at in [2, 3] {
            known_hosts.own_address_changed(seconds_in(changed_at));
            assert_eq!(
                next_look(),
                Some(seconds_in(1 + SPEC_BROUGHT_BY_A_MOVE_INTERVAL_S))
            );
        }
        known_hosts.begin_due_looks(seconds_in(6), |_relay| false);

        known_hosts.own_address_changed(seconds_in(12));
        assert_eq!(next_look(), Some(seconds_in(12)));
        assert!(!known_hosts.relays()[&relay].is_in_use);
    }

    /// How many words on one relay a case draws, and how many cases are drawn.
    const WORDS_PER_CASE: u64 = 6;
    const WORD_CASES: u64 = 500;

    /// Spec/each-host-is-known-by-itself.md, point 2: in whatever order the words on a relay are taken, the one that speaks of the newest moment decides whether it is in use.
    #[test]
    fn each_host_is_known_by_itself_2_the_newest_word_on_a_relay_decides_in_whatever_order_they_are_taken()
     {
        let relay = relay_url(HOST_RELAY);
        let origin = Instant::now();
        for case in 0..WORD_CASES {
            let mut draws = Draws::seeded(case);
            let known_hosts = hosts_at(&[(HOST_SEED, HOST_RELAY)]);
            let mut words: Vec<RelayWord> = (0..WORDS_PER_CASE)
                .map(|second| {
                    let says = [RelaySaying::Answered, RelaySaying::Lost, RAN_OUT]
                        [usize::try_from(draws.below(NonZeroU64::new(3).unwrap())).unwrap()];
                    word_on(&relay, says, later_by(origin, Duration::from_secs(second)))
                })
                .collect();
            let newest = words.last().unwrap().says;
            words.sort_by_cached_key(|_word| draws.below(NonZeroU64::MAX));

            for word in &words {
                known_hosts.take_relay_word(word, later_by(origin, Duration::from_secs(60)));
            }

            assert_eq!(
                known_hosts.relays()[&relay].is_in_use,
                newest == RelaySaying::Answered,
                "case {case}: {words:?}"
            );
        }
    }

    /// The pauses between the looks at a relay that is down (point 3 of spec/each-host-is-known-by-itself.md): 5, 10 and 20 seconds, then 30 each.
    const SPEC_PAUSES_BETWEEN_LOOKS_S: [u64; 5] = [5, 10, 20, 30, 30];

    /// The known hosts of a configuration that names each seed's host at the relay.
    pub(in crate::node) fn hosts_at(relays: &[(u8, &str)]) -> Arc<KnownHosts> {
        let hosts = relays
            .iter()
            .map(|&(seed, relay)| Host {
                id: wire::WirePublicKey::from(secret_key(seed).public()),
                relay: relay.to_owned(),
                ts: None,
                origin: HostOrigin::Configured,
            })
            .collect();
        Arc::new(KnownHosts::new(
            config_with_hosts(hosts),
            NetworkKeeping::InThisProcessAlone,
        ))
    }

    /// Spec/each-host-is-known-by-itself.md, point 3: a relay is looked at when it goes down, by a lost connection or by a failed look, then after 5, 10 and 20 seconds, then every 30, whatever loss is told of it meanwhile.
    #[test]
    fn each_host_is_known_by_itself_3_a_relay_that_is_down_is_looked_at_after_growing_pauses_until_it_answers()
     {
        let relay = relay_url(HOST_RELAY);
        let went_down = Instant::now();
        for by_a_failed_look in [false, true] {
            let known_hosts = hosts_at(&[(HOST_SEED, HOST_RELAY)]);
            let take = |says, moment| {
                known_hosts.take_relay_word(&word_on(&relay, says, moment), moment);
            };
            let next_look = || known_hosts.next_look_due(|_relay| false);
            let begin = |now| known_hosts.begin_due_looks(now, |_relay| false);
            if by_a_failed_look {
                take(RAN_OUT, went_down);
            } else {
                take(RelaySaying::Lost, went_down);
                assert_eq!(next_look(), Some(went_down));
                assert_eq!(begin(went_down), BTreeSet::from([relay.clone()]));
            }
            let mut looked_at = went_down;
            for pause in SPEC_PAUSES_BETWEEN_LOOKS_S.map(Duration::from_secs) {
                take(RAN_OUT, looked_at);
                take(RelaySaying::Lost, looked_at);
                let due = later_by(looked_at, pause);
                assert_eq!(next_look(), Some(due));
                assert_eq!(begin(looked_at), BTreeSet::new());
                assert_eq!(begin(due), BTreeSet::from([relay.clone()]));
                looked_at = due;
            }
            assert!(!known_hosts.relays()[&relay].is_in_use);

            take(RelaySaying::Answered, looked_at);

            assert!(known_hosts.relays()[&relay].is_in_use);
            assert_eq!(next_look(), None);
        }
    }

    /// Whether each record, taken so many seconds after the one before it by a node on the clock, ends a silence of its host.
    async fn silences_ended(
        known_hosts: &Arc<KnownHosts>,
        clock: &StandingClock,
        records: &[(u64, u8, &str)],
    ) -> Vec<bool> {
        let endpoint = bind(FIRST_SEED).await;
        let first_ts = FROZEN_CLOCK_MS / MILLIS_PER_SECOND;
        records
            .iter()
            .zip(first_ts..)
            .map(|(&(seconds_later, seed, relay), ts)| {
                clock.move_forward(Duration::from_secs(seconds_later));
                known_hosts.take_infrastructure(
                    &valid_record(opened_record(seed, relay, ts).unwrap()),
                    FROZEN_CLOCK_MS,
                    &endpoint,
                    &SavesWith {
                        monotonic: &clock.monotonic(),
                        ..saving(&record_dropping_every_event())
                    },
                )
            })
            .collect()
    }

    /// Spec/each-host-is-known-by-itself.md, point 9: the first record of a host after 10 seconds without any of it ends a silence, however often another host was heard meanwhile.
    #[tokio::test]
    async fn each_host_is_known_by_itself_9_a_record_ends_a_silence_where_its_own_host_was_not_heard_for_10_s()
     {
        let known_hosts = hosts_at(&[
            (HOST_SEED, HOST_RELAY),
            (SECOND_HOST_SEED, SECOND_HOST_RELAY),
        ]);
        let clock = StandingClock::standing_now();
        known_hosts.listen_from(clock.world_now());

        let ended = silences_ended(
            &known_hosts,
            &clock,
            &[
                (0, HOST_SEED, HOST_RELAY),
                (8, SECOND_HOST_SEED, SECOND_HOST_RELAY),
                (3, HOST_SEED, HOST_RELAY),
                (6, SECOND_HOST_SEED, SECOND_HOST_RELAY),
                (3, HOST_SEED, HOST_RELAY),
                (7, SECOND_HOST_SEED, SECOND_HOST_RELAY),
                (0, HOST_SEED, HOST_RELAY),
            ],
        )
        .await;

        assert_eq!(ended, [false, false, true, false, false, true, false]);
    }

    /// Spec/each-host-is-known-by-itself.md, points 6 and 9: a host never heard has been silent since the node first began to listen, a host not known before included and the only one the node's file names too; but the first host that a node learns of where its file names none ends no silence.
    #[tokio::test]
    async fn each_host_is_known_by_itself_9_a_host_never_heard_was_silent_since_the_node_began_to_listen()
     {
        let steady_then_new = [
            (0, HOST_SEED, HOST_RELAY),
            (9, HOST_SEED, HOST_RELAY),
            (1, SECOND_HOST_SEED, SECOND_HOST_RELAY),
        ];
        let alone_for_long = [
            (20, HOST_SEED, HOST_RELAY),
            (0, SECOND_HOST_SEED, SECOND_HOST_RELAY),
        ];
        let soon_after_the_last_join = [(1, HOST_SEED, HOST_RELAY)];
        let both = [
            (HOST_SEED, HOST_RELAY),
            (SECOND_HOST_SEED, SECOND_HOST_RELAY),
        ];
        for (named, joined_after, records, expected) in [
            (
                &both[..],
                &[0][..],
                &steady_then_new[..],
                &[false, false, true][..],
            ),
            (
                &both[..1],
                &[0],
                &steady_then_new[..],
                &[false, false, true][..],
            ),
            (&both[..1], &[0], &alone_for_long[..1], &[true][..]),
            (
                &both[..1],
                &[0, 9],
                &soon_after_the_last_join[..],
                &[true][..],
            ),
            (
                &both[..],
                &[],
                &steady_then_new[..],
                &[false, false, false][..],
            ),
            (&[], &[0], &alone_for_long[..], &[false, true][..]),
        ] {
            let known_hosts = hosts_at(named);
            let clock = StandingClock::standing_now();
            for seconds_later in joined_after {
                clock.move_forward(Duration::from_secs(*seconds_later));
                known_hosts.listen_from(clock.world_now());
            }

            let ended = silences_ended(&known_hosts, &clock, records).await;

            assert_eq!(
                ended,
                expected,
                "{} hosts named, joined after {joined_after:?}",
                named.len()
            );
        }
    }

    /// Spec/each-host-is-known-by-itself.md, point 6: a host that has its relay in common with another, as one whose key was made anew has with its old key, finds the other there and never itself.
    #[test]
    fn each_host_is_known_by_itself_6_a_host_never_finds_itself_at_a_relay_it_has_in_common_with_a_silent_one()
     {
        let known_hosts = hosts_at(&[(HOST_SEED, HOST_RELAY), (SECOND_HOST_SEED, HOST_RELAY)]);
        let clock = StandingClock::standing_now();
        known_hosts.listen_from(clock.world_now());
        clock.move_forward(PARTED_FROM_A_HOST_AFTER);

        let found = known_hosts.silent_hosts_at(
            &relay_url(HOST_RELAY),
            secret_key(HOST_SEED).public(),
            clock.world_now(),
        );

        assert_eq!(found, [secret_key(SECOND_HOST_SEED).public()]);
    }

    /// Spec/each-host-is-known-by-itself.md, points 1 and 2: a relay that two hosts have is down or in use for both, also for a host learned at it while it is down.
    #[tokio::test]
    async fn each_host_is_known_by_itself_1_hosts_at_one_relay_agree_on_whether_it_is_down() {
        let endpoint = bind(FIRST_SEED).await;
        let relay = relay_url(HOST_RELAY);
        let known_hosts = hosts_at(&[(HOST_SEED, HOST_RELAY)]);
        let clock = StandingClock::standing_now();
        let lost_at = clock.now();
        known_hosts.take_relay_word(&word_on(&relay, RelaySaying::Lost, lost_at), lost_at);

        known_hosts.take_infrastructure(
            &valid_record(
                opened_record(
                    SECOND_HOST_SEED,
                    HOST_RELAY,
                    FROZEN_CLOCK_MS / MILLIS_PER_SECOND,
                )
                .unwrap(),
            ),
            FROZEN_CLOCK_MS,
            &endpoint,
            &SavesWith {
                monotonic: &clock.monotonic(),
                ..saving(&record_dropping_every_event())
            },
        );
        let entries = || -> Vec<RelayEntry> {
            known_hosts
                .held()
                .hosts
                .iter()
                .map(|host| host.relay)
                .collect()
        };
        let once_learned = entries();
        clock.move_forward(Duration::from_secs(1));
        let answered_at = clock.now();
        known_hosts.take_relay_word(
            &word_on(&relay, RelaySaying::Answered, answered_at),
            answered_at,
        );

        assert_eq!(
            once_learned,
            [RelayEntry {
                state: RelayState::Down {
                    next: NextLook::first(lost_at),
                    failure: None,
                },
                newest_word: Some(lost_at),
            }; 2]
        );
        assert_eq!(
            entries(),
            [RelayEntry {
                state: RelayState::InUse,
                newest_word: Some(answered_at),
            }; 2]
        );
    }
}
