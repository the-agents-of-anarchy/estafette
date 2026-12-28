//! The known hosts of spec 3.8: the hosts the configuration names and the Infrastructure records that add or move them, kept with the network.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use iroh::{EndpointAddr, EndpointId, RelayUrl, TransportAddr};

use super::addresses::{lookup_replaced_event, replace_lookup_entry};
use super::node_error::NodeError;
use super::payload_records::admission_record;
use crate::clock::{MILLIS_PER_SECOND, WorldInstant};
use crate::config::{ConfigError, Host, HostOrigin, NetworkConfig, UnixMillis, host_relay_url};
use crate::event::{ConfigurationRewrite, Event, GossipEvent, ShortId};
use crate::keys::render_key_bytes;
use crate::net::endpoint::NodeEndpoint;
use crate::payload::{DescribedPayload, PayloadDropRule, ValidInfrastructure};
use crate::session_start::NetworkKeeping;
use crate::wire;

/// How far ahead of this node's clock a host record's ts may be and still be held (spec:779, spec:1013).
const INFRASTRUCTURE_RECORD_FUTURE_BOUND_SECONDS: u64 = 300;

/// How often a host broadcasts its signed record.
pub const INFRASTRUCTURE_RECORD_INTERVAL: Duration = Duration::from_secs(5);

/// How long a member hears no host before it counts as parted from every host: two of a host's record intervals.
pub(super) const PARTED_AFTER_NO_HOST_FOR: Duration =
    INFRASTRUCTURE_RECORD_INTERVAL.saturating_mul(2);

/// When a member last took the record of a host, of any, in the world's time, so that a silence its machine slept through counts.
#[derive(Default)]
pub(super) struct HostHeard {
    at: Option<WorldInstant>,
}

impl HostHeard {
    /// Notes a host's record taken, and tells whether it ends a silence of every host that parted this member from them; since no payload of a member begins such a silence, what a member sends at its end cannot bring it back.
    pub(super) fn ends_a_silence(&mut self, now: WorldInstant) -> bool {
        self.at
            .replace(now)
            .is_some_and(|last| now >= last.later_by(PARTED_AFTER_NO_HOST_FOR))
    }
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

/// What a valid Infrastructure record the node holds does to the known hosts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecordVerdict {
    FromKnownHost,
    FromNewHost,
}

/// What a node does with the relay of a host record it takes: a member adds it to its relay map unless it is on loopback alone (`spec/network-on-one-machine.md` decision 1), a bootstrap host keeps its own relay alone (spec 3.14).
#[derive(Debug, Clone, Copy)]
pub enum RelayOfRecord {
    AddToRelayMap,
    LeaveOutOfRelayMap,
}

/// The known hosts of spec 3.8, with the newest record `ts` held for each and where they are kept, shared by the presence loop and the stopping session.
pub struct KnownHosts {
    held: Mutex<HeldHosts>,
}

struct HeldHosts {
    config: NetworkConfig,
    keeping: NetworkKeeping,
    newer_than_file: bool,
}

impl KnownHosts {
    /// The known hosts as the configuration names them, kept where it is.
    pub(super) fn new(config: NetworkConfig, keeping: impl Into<NetworkKeeping>) -> Self {
        Self {
            held: Mutex::new(HeldHosts {
                config,
                keeping: keeping.into(),
                newer_than_file: false,
            }),
        }
    }

    /// The hosts held, locked for one operation.
    fn held(&self) -> MutexGuard<'_, HeldHosts> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether no host is known.
    pub(super) fn is_empty(&self) -> bool {
        self.held().config.hosts.is_empty()
    }

    /// The node id and relay of every known host whose id parses and whose relay is an https URL within the wire's limit.
    pub(super) fn addresses(&self) -> Vec<KnownHostAddress> {
        self.held()
            .config
            .hosts
            .iter()
            .filter_map(|host| known_host_address(host).ok())
            .collect()
    }

    /// Every configured host a rebind leaves out because its id does not parse or its relay is refused.
    pub(super) fn skipped(&self) -> Vec<SkippedHost> {
        self.held()
            .config
            .hosts
            .iter()
            .enumerate()
            .filter_map(|(index, host)| {
                known_host_address(host)
                    .err()
                    .map(|reason| SkippedHost { index, reason })
            })
            .collect()
    }

    /// The known host whose relay is `relay`, if any holds a relay that `host_relay_url` accepts equal to it.
    pub(super) fn host_with_relay(&self, relay: &RelayUrl) -> Option<ShortId> {
        self.addresses()
            .into_iter()
            .find(|host| host.relay == *relay)
            .map(|host| ShortId::from(host.id))
    }

    /// Applies the Infrastructure rows of spec 3.8, recording and returning whether the record was taken: holds a record newer than its host's last, points the lookup at its address, adds its relay as `relay` says, and saves a host not known before, recording a save that failed.
    pub(crate) async fn take_infrastructure(
        &self,
        valid: &ValidInfrastructure,
        now_ms: u64,
        endpoint: &NodeEndpoint,
        relay: RelayOfRecord,
        report: &(dyn Fn(Event) + Send + Sync),
    ) -> bool {
        let admitted = self.held().take_record(valid, now_ms);
        report(admission_record(
            valid.record().facts(),
            None,
            admitted.as_ref().err().copied(),
        ));
        let Ok(verdict) = admitted else {
            return false;
        };
        replace_lookup_entry(endpoint, &valid.record().host, &valid.record().addr);
        if let Some(event) = lookup_replaced_event(endpoint, &valid.record().host, None) {
            report(event);
        }
        match relay {
            RelayOfRecord::AddToRelayMap => {
                endpoint.hold_relay_alive(valid.relay());
                endpoint
                    .add_relay(valid.relay().clone(), ShortId::from(&valid.record().host))
                    .await;
            }
            RelayOfRecord::LeaveOutOfRelayMap => {}
        }
        if verdict == RecordVerdict::FromNewHost
            && let Err(failure) = self.save(now_ms)
        {
            report(GossipEvent::KnownHostsNotSaved(failure).into());
        }
        true
    }

    /// Keeps the known hosts with the network (spec 3.3).
    fn save(&self, now_ms: u64) -> Result<ConfigurationRewrite, ConfigError> {
        self.held().save(now_ms)
    }

    /// Keeps the known hosts with the network only when a held record is newer than the kept one (spec 3.3), returning `Saved` when a file was written and `NotNeeded` when none was.
    pub(crate) fn save_if_newer_than_file(
        &self,
        now_ms: u64,
    ) -> Result<ConfigurationRewrite, ConfigError> {
        let mut held = self.held();
        if held.newer_than_file {
            held.save(now_ms)
        } else {
            Ok(ConfigurationRewrite::NotNeeded)
        }
    }
}

impl HeldHosts {
    /// Holds the relay and `ts` of a record newer than the newest held for its host and within the future bound, adding a host never known before, or names the rule that drops the record.
    fn take_record(
        &mut self,
        valid: &ValidInfrastructure,
        now_ms: u64,
    ) -> Result<RecordVerdict, PayloadDropRule> {
        let record = valid.record();
        refuse_past_future_bound(record.ts, now_ms)?;
        let id = record.host;
        let heard = UnixMillis(now_ms);
        let verdict = match self.config.hosts.iter_mut().find(|host| host.id == id) {
            None => {
                self.config
                    .hosts
                    .push(learned_host(id, record.relay.as_str(), record.ts, heard));
                RecordVerdict::FromNewHost
            }
            Some(host) => {
                move_known_host(host, record.relay.as_str(), record.ts, heard)?;
                RecordVerdict::FromKnownHost
            }
        };
        self.newer_than_file = true;
        Ok(verdict)
    }

    /// Keeps the known hosts with the network (spec 3.3).
    fn save(&mut self, now_ms: u64) -> Result<ConfigurationRewrite, ConfigError> {
        let rewrite = self.keeping.keep(&self.config, seconds_of(now_ms))?;
        self.newer_than_file = false;
        Ok(rewrite)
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
    use crate::net::endpoint::tests::addresses_looked_up;
    use crate::node::presence::tests::{
        FIRST_SEED, FROZEN_CLOCK_MS, HOST_RELAY, HOST_SEED, NETWORK_FILE_NAME, OWNER_SEED,
        PROPERTY_CASES, bind, card, config_with_hosts, infrastructure_of, keys, relay_url,
    };
    use crate::payload::OpenedPayload;
    use crate::seeded_draws::Draws;
    use crate::test_waits::secret_key;
    use std::collections::BTreeSet;
    use std::num::NonZeroU64;
    use std::path::PathBuf;

    const UNHELD_RELAY: &str = "https://relay-unheld.estafette.invalid/";
    const NOT_A_NODE_ID_BYTE: u8 = 2;
    const NOT_A_NODE_ID: wire::WirePublicKey =
        wire::WirePublicKey::from_bytes([NOT_A_NODE_ID_BYTE; crate::crypto::KEY_LEN]);
    const NOT_A_RELAY_URL: &str = "not a relay url";
    const NEVER_FED_SEED: u8 = 92;
    const PLAIN_HTTP_RELAY: &str = "http://relay-plain.estafette.invalid/";
    const SPEC_REFUSAL_ACCEPTED: &str =
        "64 lowercase hexadecimal characters and a relay of an https URL of at most 128 bytes";

    const SECONDS_PER_DAY: u64 = 24 * 60 * 60;
    const SPEC_INFRASTRUCTURE_RECORD_EXPIRY_DAYS: u64 = 30;
    const SPEC_INFRASTRUCTURE_RECORD_EXPIRY_SECONDS: u64 =
        SPEC_INFRASTRUCTURE_RECORD_EXPIRY_DAYS * SECONDS_PER_DAY;
    const WHOLE_DAYS_DRAWN: NonZeroU64 =
        NonZeroU64::new(2 * SPEC_INFRASTRUCTURE_RECORD_EXPIRY_DAYS + 1).unwrap();
    const SECONDS_DRAWN_EACH_SIDE_OF_A_WHOLE_DAY: u64 = 1;
    const SECOND_SHIFTS_DRAWN: NonZeroU64 =
        NonZeroU64::new(2 * SECONDS_DRAWN_EACH_SIDE_OF_A_WHOLE_DAY + 1).unwrap();

    /// Whole seconds since a host was heard: whole days up to twice the expiry, shifted by up to a second either way so the expiry's own edge is drawn.
    fn drawn_seconds_since_heard(draws: &mut Draws) -> u64 {
        draws
            .below(WHOLE_DAYS_DRAWN)
            .checked_mul(SECONDS_PER_DAY)
            .and_then(|whole_days| whole_days.checked_add(draws.below(SECOND_SHIFTS_DRAWN)))
            .unwrap()
            .saturating_sub(SECONDS_DRAWN_EACH_SIDE_OF_A_WHOLE_DAY)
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

    /// Spec 3.8: the known host whose relay a relay map edit concerns is named by its five-byte id, and a relay no known host has names none.
    #[test]
    fn spec_3_8_the_known_host_with_a_relay_is_found_by_that_relay_alone() {
        let known_hosts = KnownHosts::new(
            config_with_hosts(vec![Host {
                id: wire::WirePublicKey::from(secret_key(HOST_SEED).public()),
                relay: HOST_RELAY.to_owned(),
                ts: None,
                origin: HostOrigin::Configured,
            }]),
            PathBuf::new(),
        );

        assert_eq!(
            known_hosts.host_with_relay(&relay_url(HOST_RELAY)),
            Some(ShortId::from(&card(HOST_SEED)))
        );
        assert_eq!(known_hosts.host_with_relay(&relay_url(UNHELD_RELAY)), None);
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

    /// Spec 3.8: a host learned from its record is held under its key rendered as 64 lowercase hexadecimal characters.
    #[tokio::test]
    async fn spec_3_8_a_host_learned_from_its_record_is_held_under_its_key_in_lowercase_hexadecimal()
     {
        let endpoint = bind(FIRST_SEED).await;
        let record = valid_record(
            opened_record(HOST_SEED, HOST_RELAY, FROZEN_CLOCK_MS / MILLIS_PER_SECOND).unwrap(),
        );
        let known_hosts = KnownHosts::new(config_with_hosts(Vec::new()), PathBuf::new());

        known_hosts
            .take_infrastructure(
                &record,
                FROZEN_CLOCK_MS,
                &endpoint,
                RelayOfRecord::LeaveOutOfRelayMap,
                &|_event| {},
            )
            .await;

        let held: Vec<wire::WirePublicKey> = known_hosts
            .held()
            .config
            .hosts
            .iter()
            .map(|host| host.id)
            .collect();
        assert_eq!(
            held,
            [wire::WirePublicKey::from(secret_key(HOST_SEED).public())]
        );
    }

    /// Spec 3.3 and 3.8: a host learned from its record leaves the file at a later save exactly when more than 30 days have passed since it was heard.
    #[tokio::test]
    async fn spec_3_3_a_save_keeps_a_learned_host_exactly_while_it_was_heard_within_30_days() {
        let root = crate::this_process_directory::fresh_directory_of_this_process_in(
            &std::env::temp_dir(),
            "known-hosts-expiry",
        )
        .unwrap();
        let endpoint = bind(FIRST_SEED).await;
        let record = valid_record(
            opened_record(HOST_SEED, HOST_RELAY, FROZEN_CLOCK_MS / MILLIS_PER_SECOND).unwrap(),
        );

        for case in 0..PROPERTY_CASES {
            let mut draws = Draws::seeded(case);
            let seconds_since_heard = drawn_seconds_since_heard(&mut draws);
            let path = root.join(format!("{case}-{NETWORK_FILE_NAME}"));
            let known_hosts = KnownHosts::new(config_with_hosts(Vec::new()), path.clone());
            known_hosts
                .take_infrastructure(
                    &record,
                    FROZEN_CLOCK_MS,
                    &endpoint,
                    RelayOfRecord::LeaveOutOfRelayMap,
                    &|_event| {},
                )
                .await;

            known_hosts
                .save(
                    seconds_since_heard
                        .checked_mul(MILLIS_PER_SECOND)
                        .and_then(|span| span.checked_add(FROZEN_CLOCK_MS))
                        .unwrap(),
                )
                .unwrap();

            let saved: Vec<String> = NetworkConfig::load(&path)
                .unwrap()
                .hosts
                .into_iter()
                .map(|host| host.relay)
                .collect();
            let expected: &[&str] =
                if seconds_since_heard <= SPEC_INFRASTRUCTURE_RECORD_EXPIRY_SECONDS {
                    &[HOST_RELAY]
                } else {
                    &[]
                };
            assert_eq!(
                saved, expected,
                "case {case}: saved {seconds_since_heard} s after the host was heard"
            );
        }
        crate::remove_scratch::remove_scratch(&root).unwrap();
    }

    /// spec/session-from-what-it-is-handed.md, decision 3: a network served from memory has no file, so a host learned and the end of the session write nothing and tell of no failure.
    #[tokio::test]
    async fn session_from_what_it_is_handed_decision_3_a_host_learned_by_a_network_in_memory_is_held_and_never_saved()
     {
        let endpoint = bind(FIRST_SEED).await;
        let known_hosts = KnownHosts::new(
            config_with_hosts(Vec::new()),
            NetworkKeeping::InThisProcessAlone,
        );
        let told = Mutex::new(Vec::new());
        let first_ts = FROZEN_CLOCK_MS / MILLIS_PER_SECOND;

        for ts in [first_ts, first_ts + 1] {
            known_hosts
                .take_infrastructure(
                    &valid_record(opened_record(HOST_SEED, HOST_RELAY, ts).unwrap()),
                    FROZEN_CLOCK_MS,
                    &endpoint,
                    RelayOfRecord::LeaveOutOfRelayMap,
                    &|event| told.lock().unwrap().extend(event.run_record_line()),
                )
                .await;
        }
        let rewrite = known_hosts.save_if_newer_than_file(FROZEN_CLOCK_MS);

        assert_eq!(told.into_inner().unwrap(), Vec::<String>::new());
        assert!(!known_hosts.is_empty());
        assert_eq!(rewrite.unwrap(), ConfigurationRewrite::NotNeeded);
    }

    /// Spec 3.14: a member adds the relay of a host record from a new host to its relay map, and a bootstrap host leaves it out.
    #[tokio::test]
    async fn spec_3_14_a_host_record_adds_its_relay_to_a_members_relay_map_and_not_to_a_bootstrap_hosts()
     {
        let record = valid_record(
            opened_record(HOST_SEED, HOST_RELAY, FROZEN_CLOCK_MS / MILLIS_PER_SECOND).unwrap(),
        );
        let cases = [
            (RelayOfRecord::AddToRelayMap, true),
            (RelayOfRecord::LeaveOutOfRelayMap, false),
        ];

        for (relay_of_record, relay_map_holds_the_host_relay) in cases {
            let endpoint = bind(FIRST_SEED).await;
            let known_hosts = KnownHosts::new(config_with_hosts(Vec::new()), PathBuf::new());

            known_hosts
                .take_infrastructure(
                    &record,
                    FROZEN_CLOCK_MS,
                    &endpoint,
                    relay_of_record,
                    &|_event| {},
                )
                .await;

            assert_eq!(
                endpoint.relay_map().contains(&relay_url(HOST_RELAY)),
                relay_map_holds_the_host_relay,
                "{relay_of_record:?}"
            );
        }
    }

    /// Spec 3.8: an accepted record of a host, and no refused one, brings back the look at a relay held down, though the relay map held that relay all along.
    #[tokio::test]
    async fn spec_3_8_a_relay_held_down_is_looked_at_again_once_a_record_of_its_host_is_taken() {
        let endpoint = bind(FIRST_SEED).await;
        let known_hosts = KnownHosts::new(config_with_hosts(Vec::new()), PathBuf::new());
        let first_ts = FROZEN_CLOCK_MS / MILLIS_PER_SECOND;
        let take_record_of = async |ts| {
            known_hosts
                .take_infrastructure(
                    &valid_record(opened_record(HOST_SEED, HOST_RELAY, ts).unwrap()),
                    FROZEN_CLOCK_MS,
                    &endpoint,
                    RelayOfRecord::AddToRelayMap,
                    &|_event| {},
                )
                .await
        };
        let never_fed = secret_key(NEVER_FED_SEED).public();
        take_record_of(first_ts).await;
        endpoint.hold_relays_as_probed(&[(relay_url(HOST_RELAY), false)]);
        let while_down = addresses_looked_up(endpoint.endpoint(), never_fed).await;
        take_record_of(first_ts).await;
        let after_a_refused_record = addresses_looked_up(endpoint.endpoint(), never_fed).await;

        take_record_of(first_ts + 1).await;
        let once_its_host_is_heard = addresses_looked_up(endpoint.endpoint(), never_fed).await;

        assert_eq!(while_down, None);
        assert_eq!(after_a_refused_record, None);
        assert_eq!(
            once_its_host_is_heard,
            Some(BTreeSet::from([TransportAddr::Relay(relay_url(
                HOST_RELAY
            ))]))
        );
    }
}
