#[cfg(test)]
#[path = "support/driven_runtime.rs"]
mod driven_runtime;
#[cfg(test)]
#[path = "support/events_lines.rs"]
mod events_lines;
#[cfg(test)]
#[path = "support/file_growth.rs"]
mod file_growth;
#[cfg(test)]
#[path = "lab/forger.rs"]
mod forger;
#[cfg(test)]
#[path = "lab/forgeries.rs"]
mod forgeries;
#[cfg(test)]
#[path = "support/gated_endpoint.rs"]
mod gated_endpoint;
#[cfg(test)]
#[path = "lab/handles.rs"]
mod handles;
#[cfg(test)]
#[path = "support/held_connections_of_a_dialer.rs"]
mod held_connections_of_a_dialer;
#[cfg(test)]
#[path = "lab/home_relays.rs"]
mod home_relays;
#[cfg(test)]
#[path = "support/inbox_client.rs"]
mod inbox_client;
#[cfg(test)]
#[path = "lab/killable_host.rs"]
mod killable_host;
#[cfg(test)]
#[path = "support/killed_member_at_its_peer.rs"]
mod killed_member_at_its_peer;
#[cfg(test)]
#[path = "lab/lab_machine.rs"]
mod lab_machine;
#[cfg(test)]
#[path = "lab/lab_server.rs"]
mod lab_server;
#[cfg(test)]
#[path = "lab/live_network.rs"]
mod live_network;
#[cfg(test)]
#[path = "support/mcp_server.rs"]
mod mcp_server;
#[cfg(test)]
#[path = "support/member_ended_at_its_peer.rs"]
mod member_ended_at_its_peer;
#[cfg(test)]
#[path = "support/member_events.rs"]
mod member_events;
#[cfg(test)]
#[path = "lab/member_transport_events.rs"]
mod member_transport_events;
#[cfg(test)]
#[path = "support/message_body.rs"]
mod message_body;
#[cfg(test)]
#[path = "support/new_presence_window.rs"]
mod new_presence_window;
#[cfg(test)]
#[path = "lab/observer_commands.rs"]
mod observer_commands;
#[cfg(test)]
#[path = "lab/off_topic_sender.rs"]
mod off_topic_sender;
#[cfg(test)]
#[path = "support/payload_placeholders.rs"]
mod payload_placeholders;
#[cfg(test)]
#[path = "support/payloads.rs"]
mod payloads;
#[cfg(test)]
#[path = "lab/relay_placement.rs"]
mod relay_placement;
#[cfg(test)]
#[path = "support/scratch_machine.rs"]
mod scratch_machine;
#[cfg(test)]
#[path = "lab/server_member.rs"]
mod server_member;
#[cfg(test)]
#[path = "lab/spec_3_15_tests_across_lab_servers.rs"]
mod spec_3_15_tests_across_lab_servers;
#[cfg(test)]
#[path = "support/spec_bounds.rs"]
mod spec_bounds;
#[cfg(test)]
#[path = "lab/tail.rs"]
mod tail;
#[cfg(test)]
#[path = "support/time_passing.rs"]
mod time_passing;
#[cfg(test)]
#[path = "support/timed_step.rs"]
mod timed_step;
#[cfg(test)]
use estafette_trace_reader as trace_reader;
#[cfg(test)]
use scratch_machine::{remove_scratch, this_process_directory};

#[cfg(test)]
mod live_host {
    use std::sync::{Mutex, MutexGuard, PoisonError};

    /// Lets one test at a time join the live host, whose gossip active view holds five neighbors (the `HyParView` default of iroh-gossip), so concurrent tests never evict each other's member or forger from it.
    static LIVE_HOST_SLOT: Mutex<()> = Mutex::new(());

    /// Waits for the live host to be free of every other test of this target.
    pub fn live_host_to_itself() -> MutexGuard<'static, ()> {
        LIVE_HOST_SLOT
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod spec_3_15_test_27_forged_payloads_on_the_live_network {
    use std::sync::MutexGuard;
    use std::time::Duration;

    use data_encoding::HEXLOWER;
    use estafette::config::Host;
    use estafette::crypto::sign_host_certificate;
    use estafette::wire::{Payload, SignatureBytes};
    use iroh::SecretKey;

    use crate::events_lines::{
        PAYLOAD_DROPPED_EVENT, is_dropped_payload_of, is_dropped_payload_of_seq, short_id_text,
    };
    use crate::forger::Forger;
    use crate::forgeries::{
        infrastructure_record, presence_request, remacked, sealed, unsealed, wall_clock_seconds,
    };
    use crate::lab_machine::{ClaimedMember, LabMachine};
    use crate::live_host::live_host_to_itself;
    use crate::live_network::LiveNetwork;
    use crate::payload_placeholders::wall_clock_ms;
    use crate::tail::Tail;

    /// How long a member or `tail` may take to show what a broadcast payload did.
    const ACCEPTANCE_WAIT: Duration = Duration::from_secs(60);
    /// How far a forger moves a counter after the payload was signed.
    const TAMPERING_STEP: u64 = 7;
    /// The kind of payload a presence request is, as an events line names it.
    const PRESENCE_REQUEST_KIND: &str = "presence_request";
    /// The label of the `tail` observer whose events a test reads.
    const TAIL_LABEL: &str = "tail";
    /// The kind of payload an infrastructure record is, as an events line names it.
    const INFRASTRUCTURE_KIND: &str = "infrastructure";
    /// The relay a replayed host record names, which the host's later record replaced.
    const RELAY_THE_HOST_LEFT: &str = "https://earlier-relay.estafette.invalid/";
    /// Key seed of the forger that sends the record signed by a foreign key.
    const FOREIGN_SIGNER_FORGER_SEED: u8 = 101;
    /// Key seed of the certified host that record names.
    const FOREIGN_SIGNER_HOST_SEED: u8 = 102;
    /// Key seed of the foreign key that signs it.
    const FOREIGN_SIGNER_SEED: u8 = 103;
    /// Key seed of the host whose valid record follows it.
    const FOREIGN_SIGNER_MARKER_SEED: u8 = 104;
    /// Key seed of the member, also its forger, that sends a record naming itself as host.
    const UNCERTIFIED_MEMBER_SEED: u8 = 111;
    /// Key seed of an owner the network never had, whose certificate that record carries.
    const ROGUE_OWNER_SEED: u8 = 112;
    /// Key seed of the host whose valid record follows it.
    const UNCERTIFIED_MARKER_SEED: u8 = 113;
    /// Key seed of the forger that sends the tampered record.
    const TAMPERED_FORGER_SEED: u8 = 121;
    /// Key seed of the certified host whose signed record it tampers.
    const TAMPERED_HOST_SEED: u8 = 122;
    /// Key seed of the host whose valid record follows it.
    const TAMPERED_MARKER_SEED: u8 = 123;
    /// Key seed of the forger that sends the tampered and the valid presence request.
    const TAMPERED_REQUESTER_SEED: u8 = 131;
    /// Key seed of the forger that replays an earlier record.
    const REPLAY_FORGER_SEED: u8 = 141;
    /// Key seed of the certified host whose earlier record it replays.
    const REPLAYED_HOST_SEED: u8 = 142;
    /// Key seed of the host whose valid record follows the replay.
    const REPLAY_MARKER_SEED: u8 = 143;
    /// How many earlier records of that host the replay test broadcasts: one below the accepted ts and one at it.
    const REPLAYS: usize = 2;
    /// Key seed of the forger that sends the valid record.
    const VALID_FORGER_SEED: u8 = 151;
    /// Key seed of the certified host that record names.
    const VALID_HOST_SEED: u8 = 152;
    /// Key seed of the forger that sends the unedited record whose mac `remacked` computed.
    const REMACKED_FORGER_SEED: u8 = 161;
    /// Key seed of the certified host that record names.
    const REMACKED_HOST_SEED: u8 = 162;

    /// The key every byte of whose seed is the seed.
    fn key(seed: u8) -> SecretKey {
        SecretKey::from_bytes(&[seed; 32])
    }

    /// The key's node id as the network configuration writes it.
    fn id_text(key: &SecretKey) -> String {
        HEXLOWER.encode(key.public().as_bytes())
    }

    /// A member claimed on a machine of its own, and a forger, both joined to the live network through its host.
    struct Scene {
        network: LiveNetwork,
        member: ClaimedMember,
        forger: Forger,
        _live_host: MutexGuard<'static, ()>,
    }

    impl Scene {
        /// Claims a fresh card named for the test on a fresh machine and joins a forger under the seed's key.
        #[track_caller]
        fn joined(card: &str, forger_seed: u8) -> Self {
            let live_host = live_host_to_itself();
            let network = LiveNetwork::from_environment();
            let machine = LabMachine::joined(card, &network);
            let created = machine.scratch().create_card(card, card);
            let member = machine.start_member(&created.name);
            let forger = Forger::join_through(
                key(forger_seed),
                *network.keys().gate_key(),
                network.topic(),
                network.host_address(),
            );
            Self {
                network,
                member,
                forger,
                _live_host: live_host,
            }
        }

        /// A record of the host under the live host's relay at the counter, certified by the network owner and not yet sealed.
        fn certified_record(&self, host: &SecretKey, ts: u64) -> Payload {
            infrastructure_record(
                &host.public(),
                self.network.host_relay(),
                ts,
                self.network.certify(&host.public()),
            )
        }

        /// Broadcasts a valid record of the marker host after whatever went before, waits until the member saved the marker and recorded that many records naming the forged host dropped, and returns the hosts its configuration names then, so a forgery delivered after the marker by another gossip path is read too.
        #[track_caller]
        fn hosts_after_marker(
            &self,
            marker: &SecretKey,
            forged_host: &SecretKey,
            forgeries: usize,
        ) -> Vec<Host> {
            let record = self.certified_record(marker, wall_clock_seconds());
            self.forger
                .broadcast(sealed(self.network.keys(), marker, record));
            self.member
                .machine()
                .hosts_once_named(&id_text(marker), ACCEPTANCE_WAIT);
            let forged_peer = short_id_text(forged_host);
            self.member.events().wait_until(
                &format!("{forgeries} {PAYLOAD_DROPPED_EVENT} of {INFRASTRUCTURE_KIND} records naming {forged_peer}"),
                ACCEPTANCE_WAIT,
                |lines| {
                    let dropped = lines
                        .iter()
                        .filter(|line| {
                            is_dropped_payload_of(line, INFRASTRUCTURE_KIND, &forged_peer)
                        })
                        .count();
                    (dropped >= forgeries).then_some(())
                },
            );
            self.member
                .machine()
                .hosts_once_named(&id_text(marker), ACCEPTANCE_WAIT)
        }
    }

    /// How `tail` begins the line of a presence request from the requester carrying the seq (spec 3.13, tail).
    fn presence_request_line_start(requester: &SecretKey, seq: u64) -> String {
        format!("presence-request\t1\t{}\t{seq}\t", id_text(requester))
    }

    /// Whether the hosts include the key's node id.
    fn names(hosts: &[Host], key: &SecretKey) -> bool {
        hosts
            .iter()
            .any(|host| host.id.as_bytes() == key.public().as_bytes())
    }

    /// Spec 3.15 test 27: a member saves no host from a record whose signature is by a key other than its `host`.
    #[test]
    fn spec_3_15_test_27_an_infrastructure_record_signed_by_a_key_other_than_its_host_is_dropped() {
        let scene = Scene::joined("u40-foreign-signer", FOREIGN_SIGNER_FORGER_SEED);
        let host = key(FOREIGN_SIGNER_HOST_SEED);
        let signer = key(FOREIGN_SIGNER_SEED);
        let signed_as_its_own_host = infrastructure_record(
            &signer.public(),
            scene.network.host_relay(),
            wall_clock_seconds(),
            scene.network.certify(&host.public()),
        );
        let Payload::Infrastructure(mut record) = unsealed(&sealed(
            scene.network.keys(),
            &signer,
            signed_as_its_own_host,
        )) else {
            panic!("an infrastructure record unseals as one");
        };
        record.host = estafette::wire::PublicKey::from(host.public());

        scene.forger.broadcast(remacked(
            scene.network.keys(),
            Payload::Infrastructure(record),
        ));
        let hosts = scene.hosts_after_marker(&key(FOREIGN_SIGNER_MARKER_SEED), &host, 1);
        drop(scene);

        assert!(!names(&hosts, &host), "{hosts:?}");
    }

    /// Spec 3.15 test 27: a member saves no host from a record of a member the network owner never certified.
    #[test]
    fn spec_3_15_test_27_an_infrastructure_record_of_a_member_the_owner_never_certified_is_dropped()
    {
        let scene = Scene::joined("u40-uncertified", UNCERTIFIED_MEMBER_SEED);
        let member = key(UNCERTIFIED_MEMBER_SEED);
        let rogue_certificate = SignatureBytes(
            sign_host_certificate(&key(ROGUE_OWNER_SEED), &member.public()).to_bytes(),
        );
        let record = infrastructure_record(
            &member.public(),
            scene.network.host_relay(),
            wall_clock_seconds(),
            rogue_certificate,
        );

        scene
            .forger
            .broadcast(sealed(scene.network.keys(), &member, record));
        let hosts = scene.hosts_after_marker(&key(UNCERTIFIED_MARKER_SEED), &member, 1);
        drop(scene);

        assert!(!names(&hosts, &member), "{hosts:?}");
    }

    /// Spec 3.15 test 27: a member saves no host from a record changed after its host signed it.
    #[test]
    fn spec_3_15_test_27_a_tampered_infrastructure_record_is_dropped() {
        let scene = Scene::joined("u40-tampered", TAMPERED_FORGER_SEED);
        let host = key(TAMPERED_HOST_SEED);
        let record = scene.certified_record(&host, wall_clock_seconds());
        let Payload::Infrastructure(mut tampered) =
            unsealed(&sealed(scene.network.keys(), &host, record))
        else {
            panic!("an infrastructure record unseals as one");
        };
        tampered.ts = tampered.ts.checked_add(TAMPERING_STEP).unwrap();

        scene.forger.broadcast(remacked(
            scene.network.keys(),
            Payload::Infrastructure(tampered),
        ));
        let hosts = scene.hosts_after_marker(&key(TAMPERED_MARKER_SEED), &host, 1);
        drop(scene);

        assert!(!names(&hosts, &host), "{hosts:?}");
    }

    /// Spec 3.15 test 27, for the fifth payload: `tail` prints no presence request changed after its requester signed it.
    #[test]
    fn spec_3_15_test_27_a_tampered_presence_request_is_dropped() {
        let _live_host = live_host_to_itself();
        let network = LiveNetwork::from_environment();
        let observer = LabMachine::fresh("u40-tail", &network);
        network.join(&observer.scratch().directories());
        let mut tail_command = observer.scratch().command();
        tail_command.args(["tail", network.name()]);
        let tail = Tail::start(observer.scratch(), tail_command);
        let requester = key(TAMPERED_REQUESTER_SEED);
        let forger = Forger::join_through(
            key(TAMPERED_REQUESTER_SEED),
            *network.keys().gate_key(),
            network.topic(),
            network.host_address(),
        );
        let signed_seq = wall_clock_ms();
        let tampered_seq = signed_seq.checked_add(TAMPERING_STEP).unwrap();
        let valid_seq = tampered_seq.checked_add(TAMPERING_STEP).unwrap();
        let Payload::PresenceRequest(mut tampered) = unsealed(&sealed(
            network.keys(),
            &requester,
            presence_request(&requester.public(), signed_seq),
        )) else {
            panic!("a presence request unseals as one");
        };
        tampered.seq = tampered_seq;
        let tampered_line_start = presence_request_line_start(&requester, tampered_seq);
        let valid_line_start = presence_request_line_start(&requester, valid_seq);

        forger.broadcast(remacked(network.keys(), Payload::PresenceRequest(tampered)));
        forger.broadcast(sealed(
            network.keys(),
            &requester,
            presence_request(&requester.public(), valid_seq),
        ));
        let mut printed = tail.lines_until(
            &format!("line of the valid presence request of seq {valid_seq}"),
            ACCEPTANCE_WAIT,
            |line| line.starts_with(&valid_line_start),
        );
        let requester_peer = short_id_text(&requester);
        observer.observer_events(TAIL_LABEL).wait_until(
            &format!("{PAYLOAD_DROPPED_EVENT} of the tampered {PRESENCE_REQUEST_KIND} signed by {requester_peer} with seq {tampered_seq}"),
            ACCEPTANCE_WAIT,
            |lines| {
                lines
                    .iter()
                    .any(|line| {
                        is_dropped_payload_of_seq(
                            line,
                            PRESENCE_REQUEST_KIND,
                            &requester_peer,
                            tampered_seq,
                        )
                    })
                    .then_some(())
            },
        );
        printed.extend(tail.lines_printed_so_far());

        assert!(
            !printed
                .iter()
                .any(|line| line.starts_with(&tampered_line_start)),
            "{printed:?}"
        );
    }

    /// Spec 3.15 test 27: a host's records with a `ts` below or equal to the last accepted leave the saved host as the accepted record left it.
    #[test]
    fn spec_3_15_test_27_a_replayed_infrastructure_record_with_a_ts_not_newer_than_the_last_accepted_is_dropped()
     {
        let scene = Scene::joined("u40-replay", REPLAY_FORGER_SEED);
        let host = key(REPLAYED_HOST_SEED);
        let accepted_ts = wall_clock_seconds();
        let certificate = scene.network.certify(&host.public());
        let replayed_below = sealed(
            scene.network.keys(),
            &host,
            infrastructure_record(
                &host.public(),
                RELAY_THE_HOST_LEFT,
                accepted_ts.checked_sub(1).unwrap(),
                certificate,
            ),
        );
        let replayed_at_the_accepted_ts = sealed(
            scene.network.keys(),
            &host,
            infrastructure_record(
                &host.public(),
                RELAY_THE_HOST_LEFT,
                accepted_ts,
                certificate,
            ),
        );
        let accepted = sealed(
            scene.network.keys(),
            &host,
            infrastructure_record(
                &host.public(),
                scene.network.host_relay(),
                accepted_ts,
                certificate,
            ),
        );
        scene.forger.broadcast(accepted);
        scene
            .member
            .machine()
            .hosts_once_named(&id_text(&host), ACCEPTANCE_WAIT);

        scene.forger.broadcast(replayed_below);
        scene.forger.broadcast(replayed_at_the_accepted_ts);
        let hosts = scene.hosts_after_marker(&key(REPLAY_MARKER_SEED), &host, REPLAYS);

        let saved = hosts
            .iter()
            .find(|saved| saved.id.as_bytes() == host.public().as_bytes());
        assert_eq!(
            saved.map(|saved| (saved.relay.as_str(), saved.ts)),
            Some((scene.network.host_relay(), Some(accepted_ts))),
            "{hosts:?}"
        );
    }

    /// Spec 3.15 test 27, control for the forged cases: a sealed record left unedited, its mac computed afresh by `remacked`, is saved, so a forgery built with `remacked` passes the mac and reaches the check its case names.
    #[test]
    fn spec_3_15_test_27_a_remacked_unedited_record_is_accepted() {
        let scene = Scene::joined("u40-remacked", REMACKED_FORGER_SEED);
        let host = key(REMACKED_HOST_SEED);
        let ts = wall_clock_seconds();
        let record = scene.certified_record(&host, ts);
        let unedited = unsealed(&sealed(scene.network.keys(), &host, record));

        scene
            .forger
            .broadcast(remacked(scene.network.keys(), unedited));
        let hosts = scene
            .member
            .machine()
            .hosts_once_named(&id_text(&host), ACCEPTANCE_WAIT);

        let saved = hosts
            .iter()
            .find(|saved| saved.id.as_bytes() == host.public().as_bytes());
        assert_eq!(
            saved.map(|saved| (saved.relay.as_str(), saved.ts)),
            Some((scene.network.host_relay(), Some(ts))),
            "{hosts:?}"
        );
    }

    /// Spec 3.15 test 27: a member saves the host of a valid record with its relay and `ts`.
    #[test]
    fn spec_3_15_test_27_a_valid_infrastructure_record_is_accepted() {
        let scene = Scene::joined("u40-valid", VALID_FORGER_SEED);
        let host = key(VALID_HOST_SEED);
        let ts = wall_clock_seconds();
        let record = scene.certified_record(&host, ts);

        scene
            .forger
            .broadcast(sealed(scene.network.keys(), &host, record));
        let hosts = scene
            .member
            .machine()
            .hosts_once_named(&id_text(&host), ACCEPTANCE_WAIT);

        let saved = hosts
            .iter()
            .find(|saved| saved.id.as_bytes() == host.public().as_bytes());
        assert_eq!(
            saved.map(|saved| (saved.relay.as_str(), saved.ts)),
            Some((scene.network.host_relay(), Some(ts))),
            "{hosts:?}"
        );
    }
}

#[cfg(test)]
mod spec_3_15_test_28_addresses_on_the_live_network {
    use std::time::{Duration, Instant};

    use data_encoding::HEXLOWER;
    use estafette::keys::render_public_key;
    use estafette::wire::{HostAddr, Version};
    use serde_json::Value;

    use crate::events_lines::{KIND_FIELD, PRESENCE_PAYLOAD_KIND};
    use crate::home_relays::{
        every_member_homed_at_the_kill_on, every_member_homed_on, live_host_record_accepted,
        raw_lines_of_running_member, raw_lines_once_stamped_past,
    };
    use crate::killable_host::KillableHost;
    use crate::lab_machine::{ClaimedMember, LabMachine};
    use crate::live_host::live_host_to_itself;
    use crate::live_network::LiveNetwork;
    use crate::member_events::COUNTERS_EVENT;
    use crate::relay_placement::placement_held;
    use crate::tail::{
        HOST_RELAY_COLUMN, INFRASTRUCTURE_KIND, PRESENCE_ADDR_COLUMN, Tail, announced_relays,
        columns_of_kind, columns_of_presence_of,
    };
    use crate::time_passing::SNAPSHOT_PROVING_A_SPAN_WITHIN;
    use crate::trace_reader::{TraceLine, WallMs};

    /// How long the member may take to announce an address naming the doomed host's relay, and to announce after the kill at all.
    const ANNOUNCEMENT_WAIT: Duration = Duration::from_secs(60);
    /// Spec 3.15 test 28: the bound within which a member's address lists only live relays after its home relay is killed.
    const SPEC_LIVE_RELAYS_WITHIN: Duration = Duration::from_millis(2000);
    /// The re-announce interval of spec:777, which holds any address change for this long after the member's last Presence.
    const SPEC_REANNOUNCE_INTERVAL: Duration = Duration::from_millis(2000);
    /// How long the member may take to fall quiet for a re-announce interval before the kill.
    const PRESENCE_QUIET_WAIT: Duration = Duration::from_secs(60);
    /// The card and handle of the member homed on the doomed host.
    const MEMBER_CARD: &str = "u40-relay-loss";
    /// The scratch tag of the machine whose `tail` observes the member.
    const OBSERVER_TAG: &str = "u40-relay-tail";
    /// The event a member records for each payload it broadcasts, and its field naming the payload's kind (spec/observability.md decision 9).
    const PAYLOAD_BROADCAST_EVENT: &str = "gossip.payload_broadcast";

    /// The wall-clock stamps of the member's last Presence broadcast and of a counters snapshot it recorded at least a re-announce interval after it, once its timeline holds both.
    fn quiet_for_a_reannounce_interval_since_the_last_presence(
        lines: &[TraceLine],
    ) -> Option<(WallMs, WallMs)> {
        let last_presence_ms = lines
            .iter()
            .filter(|line| {
                line.event == PAYLOAD_BROADCAST_EVENT
                    && line.value(KIND_FIELD) == Some(&Value::from(PRESENCE_PAYLOAD_KIND))
            })
            .map(|line| line.wall_ms)
            .max()?;
        let quiet_ends_ms = WallMs(
            last_presence_ms
                .0
                .saturating_add(u64::try_from(SPEC_REANNOUNCE_INTERVAL.as_millis()).unwrap()),
        );
        lines
            .iter()
            .find(|line| line.event == COUNTERS_EVENT && line.wall_ms >= quiet_ends_ms)
            .map(|line| (last_presence_ms, line.wall_ms))
    }

    /// The relay URLs a `tail` line announces for the card, when it is a presence of that card.
    fn relays_announced_by(line: &str, card: &str) -> Option<Vec<String>> {
        let columns = columns_of_presence_of(line, card)?;
        announced_relays(columns.get(PRESENCE_ADDR_COLUMN)?)
    }

    /// Whether a `tail` line is an infrastructure record of the host whose relay is the one given.
    fn is_a_record_of_the_host_relaying_through(line: &str, relay: &str) -> bool {
        columns_of_kind(line, INFRASTRUCTURE_KIND)
            .is_some_and(|columns| columns.get(HOST_RELAY_COLUMN) == Some(&relay))
    }

    /// The member as a node to join the topic through, so the observer is its gossip neighbor whichever other neighbors the topic gives it.
    fn member_reached_through_its_home_relay(card: &str, doomed: &KillableHost) -> HostAddr {
        HostAddr {
            v: Version::CURRENT,
            id: estafette::wire::PublicKey::from_bytes(
                HEXLOWER
                    .decode(card.as_bytes())
                    .unwrap()
                    .try_into()
                    .unwrap(),
            ),
            relay: doomed.address().relay.clone(),
        }
    }

    /// A member homed on the doomed host's relay, with a `tail` joined through it alone.
    struct HomedMember {
        card: String,
        tail: Tail,
        member: ClaimedMember,
        _observer: LabMachine,
    }

    /// Starts a member whose only host is the doomed one and a `tail` joined through it, returning them once its first announced relays, required to be the doomed host's alone, are followed at the tail by the live host's record and the member's own raw trace records its acceptance of that record, and the one read of that trace then names the doomed host's relay as its home.
    #[track_caller]
    fn start_member_homed_on(network: &LiveNetwork, doomed: &KillableHost) -> HomedMember {
        let machine = LabMachine::fresh(MEMBER_CARD, network);
        network.join_through(
            &machine.scratch().directories(),
            std::slice::from_ref(doomed.address()),
        );
        let card = render_public_key(&machine.scratch().create_card(MEMBER_CARD, MEMBER_CARD).id);
        let started = Instant::now();
        let member = machine.start_member(MEMBER_CARD);
        let observer = LabMachine::fresh(OBSERVER_TAG, network);
        network.join_through(
            &observer.scratch().directories(),
            &[member_reached_through_its_home_relay(&card, doomed)],
        );
        let mut tail_command = observer.scratch().command();
        tail_command.args(["tail", network.name()]);
        let tail = Tail::start(observer.scratch(), tail_command);
        let (first_homed, _) = tail.first_line_after(
            &format!("presence of {card} naming a relay"),
            started,
            ANNOUNCEMENT_WAIT,
            |line| relays_announced_by(line, &card).is_some_and(|relays| !relays.is_empty()),
        );
        assert_eq!(
            relays_announced_by(&first_homed, &card),
            Some(vec![doomed.relay().to_owned()]),
            "{MEMBER_CARD}'s first presence names other relays than {} alone: {first_homed}",
            doomed.relay()
        );
        tail.first_line_after(
            &format!(
                "record of the host relaying through {}",
                network.host_relay()
            ),
            Instant::now(),
            ANNOUNCEMENT_WAIT,
            |line| is_a_record_of_the_host_relaying_through(line, network.host_relay()),
        );
        live_host_record_accepted(member.events(), network.host_address().id);
        let own_traces = member.own_traces();
        if let Err(refusal) = every_member_homed_on(
            doomed.relay(),
            [(MEMBER_CARD, own_traces.as_path())],
            raw_lines_of_running_member,
        ) {
            panic!("{refusal}");
        }
        HomedMember {
            card,
            tail,
            member,
            _observer: observer,
        }
    }

    /// Spec 3.15 test 28: within 2000 ms of the kill of a member's home relay, the member announces an address whose relays are the live host's alone, the kill waiting until the member's last Presence is a re-announce interval old so spec:777 cannot hold that announcement past the bound, and the member's own raw trace naming the killed relay as its home at the kill.
    #[test]
    fn spec_3_15_test_28_within_2000_ms_of_its_home_relays_death_a_member_lists_only_live_relays() {
        let _live_host = live_host_to_itself();
        let network = LiveNetwork::from_environment();
        let doomed = KillableHost::from_environment(&network);
        placement_held(doomed.relay(), network.host_relay());
        let homed = start_member_homed_on(&network, &doomed);
        let (last_presence_ms, quiet_proved_ms) = homed.member.events().wait_until(
            &format!(
                "{COUNTERS_EVENT} at least {SPEC_REANNOUNCE_INTERVAL:?} after the last presence {} broadcast",
                homed.card
            ),
            PRESENCE_QUIET_WAIT.saturating_add(SNAPSHOT_PROVING_A_SPAN_WITHIN),
            |lines| quiet_for_a_reannounce_interval_since_the_last_presence(&lines),
        );

        let kill = doomed.kill();
        let mut announced_after_the_kill = Vec::new();
        let after_the_kill = loop {
            let (line, after) = homed.tail.first_line_after(
                &format!(
                    "presence of {} after the kill of its home relay",
                    homed.card
                ),
                kill.sent,
                ANNOUNCEMENT_WAIT,
                |line| relays_announced_by(line, &homed.card).is_some(),
            );
            let lists_only_the_live_relay =
                relays_announced_by(&line, &homed.card).is_some_and(|relays| {
                    !relays.is_empty() && relays.iter().all(|relay| relay == network.host_relay())
                });
            announced_after_the_kill.push(format!("{after:?} {line}"));
            if lists_only_the_live_relay {
                break after;
            }
        };
        let own_traces = homed.member.own_traces();
        if let Err(refusal) = every_member_homed_at_the_kill_on(
            doomed.relay(),
            kill.instant,
            [(MEMBER_CARD, own_traces.as_path())],
            |traces| raw_lines_once_stamped_past(traces, kill.instant),
        ) {
            panic!("{refusal}");
        }

        assert!(
            after_the_kill <= SPEC_LIVE_RELAYS_WITHIN,
            "no presence listing only live relays within {SPEC_LIVE_RELAYS_WITHIN:?} of the kill sent at {:?}, whose command returned at {:?}, {:?} later; the last presence broadcast the member recorded before the kill's wait ended was stamped {last_presence_ms} ms, and its snapshot at {quiet_proved_ms} ms proved a re-announce interval had passed; presences after the send: {announced_after_the_kill:#?}",
            kill.sent,
            kill.returned,
            kill.returned.duration_since(kill.sent)
        );
    }
}

#[cfg(test)]
mod spec_3_15_two_members_through_the_live_host {
    use std::cell::RefCell;
    use std::fs;
    use std::net::{Ipv6Addr, SocketAddr, SocketAddrV6};
    use std::time::{Duration, Instant};

    use estafette::crypto::NetworkKeys;
    use estafette::keys::{parse_secret_key, render_public_key};
    use estafette::net::direct::DirectServer;
    use estafette::wire::{self, Addr, MessageId, Payload, Presence, SignatureBytes, Version};
    use iroh::{EndpointAddr, EndpointId, RelayUrl, SecretKey, TransportAddr};
    use serde_json::{Value, json};

    use crate::events_lines::{
        ACKNOWLEDGED_OUTCOME, INTRODUCE_KIND, MESSAGE_FIELD, PAYLOAD_DROPPED_EVENT, PEER_FIELD,
        PRESENCE_PAYLOAD_KIND, REQUEST_SENT_EVENT, is_accepted_payload_of,
        is_acknowledged_request_of_kind, is_dropped_payload_of_seq, short_id_text,
    };
    use crate::forger::Forger;
    use crate::handles::{HANDLE_TAG_LETTERS, unique_handle};
    use crate::held_connections_of_a_dialer::HeldConnections;
    use crate::inbox_client::{FRAME_WAIT, InboxClient, NO_FURTHER_FRAME_WINDOW};
    use crate::killed_member_at_its_peer::{
        SPEC_NEIGHBOR_DOWN_AND_PROBE_WITHIN, assert_killed_member_is_unreachable_then_unsendable,
    };
    use crate::lab_machine::LabMachine;
    use crate::live_host::live_host_to_itself;
    use crate::live_network::LiveNetwork;
    use crate::mcp_server::{
        INIT_TOOL, McpServer, PRESENCE_WAIT, SEND_TOOL, call_succeeded, gone, init_arguments,
        online, send_arguments,
    };
    use crate::member_ended_at_its_peer::{
        assert_send_answered_after_input_ended, assert_stopped_member_is_gone_then_unreachable,
        wait_for_input_ended,
    };
    use crate::member_events::MemberEvents;
    use crate::message_body::BODY;
    use crate::new_presence_window::{assert_acknowledged_promptly_after, new_presence_accepted};
    use crate::off_topic_sender::{IntroducedUnderItsHandle, OffTopicSender};
    use crate::payload_placeholders::{UNSET_MAC, wall_clock_ms, wall_clock_reading};
    use crate::payloads::{presence_signed_by, presence_signed_by_at};
    use crate::scratch_machine::Card;
    use crate::tail::{
        COLUMN_SEPARATOR, PRESENCE_ADDR_COLUMN, PRESENCE_LINE_KIND, PrintedAddr, Tail,
        columns_of_presence_of,
    };
    use crate::time_passing::wait_for_time_to_pass;
    use crate::timed_step::timed;
    use crate::trace_reader::TraceLine;

    /// A relay a test's presence line prints that is no relay URL.
    const NOT_A_RELAY_URL: &str = "not a relay url";
    /// The byte every byte of the key of the card whose presence announces that relay is made of.
    const RELAY_REFUSAL_CARD_SEED: u8 = 8;
    /// The byte every byte of the key of the card whose presence the payload fixture holds is made of.
    const PRESENCE_CARD_SEED: u8 = 17;
    /// The byte every byte of the key of a card the payload fixture's presence is not of is made of.
    const OTHER_PRESENCE_CARD_SEED: u8 = 18;
    /// Bytes that decode as no payload.
    const NOT_A_PAYLOAD: &[u8] = b"not a payload";

    /// Spec 3.15 test 17: the encoded size of the largest Presence, its worst case summed field by field.
    const SPEC_LARGEST_PRESENCE_BYTES: usize = 3951;
    /// The gossip frame limit of spec 3.14.
    const SPEC_GOSSIP_FRAME_BYTES: usize = 4096;
    /// What the gossip layer takes of each frame, so a Presence fits within the rest (spec 3.15 test 17).
    const SPEC_GOSSIP_LAYER_OVERHEAD_BYTES: usize = 38;
    /// The most bytes a Presence takes to fit its gossip frame (spec 3.15 test 17).
    const SPEC_PRESENCE_MAX_FRAMED_BYTES: usize =
        SPEC_GOSSIP_FRAME_BYTES - SPEC_GOSSIP_LAYER_OVERHEAD_BYTES;
    /// The limit of the serialized public mapping of spec 3.14.
    const SPEC_PUBLIC_MAX_BYTES: usize = 3072;
    /// The longest effective handle a member announces, a requested handle with its suffix (spec 3.1).
    const SPEC_ANNOUNCED_HANDLE_MAX_CHARACTERS: usize = 53;
    /// The longest handle a card requests (spec 3.1).
    const SPEC_REQUESTED_HANDLE_MAX_CHARACTERS: usize = 32;
    /// The most relay URLs an Addr carries (spec 3.6 address caps).
    const SPEC_RELAY_URLS_PER_ADDR: u16 = 4;
    /// The longest relay URL an Addr carries (spec 3.6 address caps).
    const SPEC_RELAY_URL_MAX_BYTES: usize = 128;
    /// The most direct addresses an Addr carries (spec 3.6 address caps).
    const SPEC_DIRECT_ADDRS_PER_ADDR: u16 = 8;
    /// The largest port, whose varint takes the 3 bytes spec 3.15 test 17 counts for a port.
    const LARGEST_THREE_BYTE_VARINT_PORT: u16 = 65_535;
    /// The bytes of a relay URL around its host: the scheme and the closing slash.
    const RELAY_URL_FRAME_BYTES: usize = "https://".len() + "/".len();
    /// The first segment of the IPv6 documentation prefix `2001:db8::/32`, where no host is reached.
    const DOCUMENTATION_PREFIX_FIRST_SEGMENT: u16 = 0x2001;
    /// The second segment of the IPv6 documentation prefix `2001:db8::/32`.
    const DOCUMENTATION_PREFIX_SECOND_SEGMENT: u16 = 0x0db8;
    /// The key of the public mapping whose value fills the mapping to its limit.
    const PUBLIC_NOTES_KEY: &str = "notes";
    /// The bytes compact JSON spends on a mapping of one string key and one string value beyond the two strings.
    const COMPACT_JSON_MAPPING_FRAME_BYTES: usize = r#"{"":""}"#.len();
    /// How long the recipient that holds a call's connection unserved may take to receive it: the member's connect timeout of spec 3.14, 5000 ms.
    const CONNECTION_HELD_WITHIN: Duration = Duration::from_secs(5);
    /// The description a member's first session gives at init.
    const FIRST_SESSION: &str = "first session";
    /// The description a member's second session on the same card gives at init, so its Presence differs from the first's.
    const SECOND_SESSION: &str = "second session";
    /// Spec 3.15 test 11: the frames a client reads before it reconnects, its `since` on reconnecting.
    const MESSAGES_BEFORE_RECONNECT: u64 = 3;
    /// Spec 3.15 test 11: the frames sent in all.
    const MESSAGES_IN_ALL: u64 = 5;
    /// The init tool's argument holding the description it inserts into the card's public mapping (spec 3.10).
    const DESCRIPTION_ARGUMENT: &str = "description";
    /// The id of the Message the card off the topic sends in spec 3.15 test 8.
    const OFF_TOPIC_MESSAGE_ID: MessageId = [8; 16];
    /// The scratch tag of the machine whose `tail` reads the receiver's address in spec 3.15 test 8.
    const TAIL_MACHINE_TAG: &str = "t8-tail";
    /// The observer command that prints each gossip payload as it arrives (spec 3.13).
    const TAIL_COMMAND: &str = "tail";
    /// The event a member records for each inbox frame it delivers, and its field naming the frame's message id (spec/observability.md decision 9).
    const FRAME_DELIVERED_EVENT: &str = "inbox.frame_delivered";
    /// How long a member may take to have its Introduce to the sender of a Message acknowledged after it recorded the Message's frame: chosen, not measured, above the 5000 ms connect and 10000 ms ack timeouts of spec 3.14 together.
    const INTRODUCE_ACKNOWLEDGED_WAIT: Duration = Duration::from_secs(30);

    /// A member on its own machine, joined to the live network with its card claimed.
    struct LabMember {
        member: McpServer,
        card: Card,
        handle: String,
        claim: Value,
        machine: LabMachine,
    }

    /// Waits until the member has recorded the replayed presence, the one signed by the key with that seq, dropped.
    #[track_caller]
    fn replay_dropped_by(member: &LabMember, signer: &SecretKey, seq: u64) {
        let signer_peer = short_id_text(signer);
        member.member.events().wait_until(
            &format!("{PAYLOAD_DROPPED_EVENT} of the {PRESENCE_PAYLOAD_KIND} signed by {signer_peer} with seq {seq}"),
            PRESENCE_WAIT,
            |lines| {
                lines
                    .iter()
                    .any(|line| is_dropped_payload_of_seq(line, PRESENCE_PAYLOAD_KIND, &signer_peer, seq))
                    .then_some(())
            },
        );
    }

    /// Claims a fresh card requesting the handle, with the description, on a fresh machine joined to the live network.
    #[track_caller]
    fn lab_member(
        network: &LiveNetwork,
        machine_tag: &str,
        handle: &str,
        description: &str,
    ) -> LabMember {
        let machine = LabMachine::joined(machine_tag, network);
        let card = machine
            .scratch()
            .create_card(&format!("{machine_tag}-card"), handle);
        let mut member = machine.start_server();
        let claim = member.call(
            INIT_TOOL,
            &init_arguments_describing(&card.name, description),
        );
        assert!(call_succeeded(&claim), "{claim}");
        LabMember {
            member,
            card,
            handle: handle.to_owned(),
            claim,
            machine,
        }
    }

    /// The init tool's arguments claiming the card of that name with the description (spec 3.10).
    fn init_arguments_describing(card: &str, description: &str) -> Value {
        let mut arguments = init_arguments(card);
        arguments[DESCRIPTION_ARGUMENT] = json!(description);
        arguments
    }

    /// Waits until each member lists the other online.
    #[track_caller]
    fn meet(first: &mut LabMember, second: &mut LabMember) {
        first
            .member
            .peer_within(&second.handle, PRESENCE_WAIT, online);
        second
            .member
            .peer_within(&first.handle, PRESENCE_WAIT, online);
    }

    /// Sends the body to the handle through the member's send tool and returns the envelope.
    #[track_caller]
    fn send(from: &mut LabMember, to: &str, body: &str) -> Value {
        from.member.send(to, body)
    }

    /// The address of the card as announced by the first presence of it that a `tail` on a machine of its own prints, requiring that presence within the presence wait.
    #[track_caller]
    fn address_tail_prints_for(network: &LiveNetwork, card: EndpointId) -> EndpointAddr {
        let observer = LabMachine::joined(TAIL_MACHINE_TAG, network);
        let mut command = observer.scratch().command();
        command.args([TAIL_COMMAND, network.name()]);
        let tail = Tail::start(observer.scratch(), command);
        let announced = RefCell::new(None);
        tail.lines_until(&format!("presence of {card}"), PRESENCE_WAIT, |line| {
            *announced.borrow_mut() = address_announced_by(line, card);
            announced.borrow().is_some()
        });
        announced.into_inner().unwrap()
    }

    /// The address a presence line of `tail` announces for the card, none when the line is no presence of that card, failing the test, naming the place and the reason, when a presence of that card announces an address or a relay that does not parse.
    #[track_caller]
    fn address_announced_by(line: &str, card: EndpointId) -> Option<EndpointAddr> {
        let columns = columns_of_presence_of(line, &render_public_key(&card))?;
        let addr = columns
            .get(PRESENCE_ADDR_COLUMN)
            .unwrap_or_else(|| panic!("the presence of {card} has no addr column: {line}"));
        let printed: PrintedAddr = serde_json::from_str(addr).unwrap_or_else(|refusal| {
            panic!("the addr of the presence of {card} does not parse: {refusal}; line: {line}")
        });
        let relays = printed.relays.iter().enumerate().map(|(place, relay)| {
            TransportAddr::Relay(relay.parse().unwrap_or_else(|refusal| {
                panic!(
                    "relay {place} of the addr of the presence of {card}, {relay:?}, does not parse: {refusal}; line: {line}"
                )
            }))
        });
        let direct = printed.direct.into_iter().map(TransportAddr::Ip);
        Some(EndpointAddr::from_parts(card, relays.chain(direct)))
    }

    /// Proves the judge of spec 3.15 test 8.
    #[test]
    fn lab_support_a_presence_of_the_card_whose_relay_does_not_parse_fails_naming_the_relays_place_and_why()
     {
        let card = SecretKey::from_bytes(&[RELAY_REFUSAL_CARD_SEED; 32]).public();
        let line = [
            PRESENCE_LINE_KIND,
            "1",
            &render_public_key(&card),
            "handle",
            "public",
            "seq",
            &format!(r#"{{"relays":["https://relay.example/","{NOT_A_RELAY_URL}"],"direct":[]}}"#),
        ]
        .join(&COLUMN_SEPARATOR.to_string());
        let refusal = NOT_A_RELAY_URL.parse::<RelayUrl>().unwrap_err();

        let failure = std::panic::catch_unwind(|| address_announced_by(&line, card))
            .expect_err("a presence whose relay does not parse was read");

        let message = failure.downcast_ref::<String>().unwrap();
        assert!(
            message.contains("relay 1")
                && message.contains(&format!("{NOT_A_RELAY_URL:?}"))
                && message.contains(&format!("does not parse: {refusal};")),
            "{message}"
        );
    }

    /// The numbers of the member's events lines recording a Presence signed by the peer accepted before the frame of the message, once that frame is recorded, requiring it within the frame wait.
    #[track_caller]
    fn presences_accepted_before_the_frame(
        events: &MemberEvents,
        peer: &str,
        message: MessageId,
    ) -> Vec<u64> {
        let message_text = uuid::Uuid::from_bytes(message).to_string();
        events.wait_until(
            &format!("{FRAME_DELIVERED_EVENT} of message {message_text}"),
            FRAME_WAIT,
            |lines| presences_accepted_before_the_frame_in(&lines, peer, &message_text),
        )
    }

    /// The numbers of the lines recording a Presence signed by the peer accepted before the line recording the frame of the message of that id text, none while no line records that frame.
    fn presences_accepted_before_the_frame_in(
        lines: &[TraceLine],
        peer: &str,
        message_text: &str,
    ) -> Option<Vec<u64>> {
        let frame = lines.iter().find(|line| {
            line.event == FRAME_DELIVERED_EVENT
                && line.value(MESSAGE_FIELD) == Some(&Value::from(message_text))
        })?;
        Some(
            lines
                .iter()
                .filter(|line| line.n < frame.n && is_accepted_presence_of(line, peer))
                .map(|line| line.n)
                .collect(),
        )
    }

    /// Whether the events line records a Presence signed by the peer accepted.
    fn is_accepted_presence_of(line: &TraceLine, peer: &str) -> bool {
        is_accepted_payload_of(line, PRESENCE_PAYLOAD_KIND, peer)
    }

    /// Waits until the member records an Introduce it sent to the peer acknowledged, requiring it within the introduce wait.
    #[track_caller]
    fn introduce_acknowledged_by(events: &MemberEvents, peer: &str) {
        events.wait_until(
            &format!(
                "{REQUEST_SENT_EVENT} of an {INTRODUCE_KIND} to {peer} {ACKNOWLEDGED_OUTCOME}"
            ),
            INTRODUCE_ACKNOWLEDGED_WAIT,
            |lines| {
                lines
                    .iter()
                    .any(|line| {
                        is_acknowledged_request_of_kind(line, INTRODUCE_KIND)
                            && line.value(PEER_FIELD) == Some(&Value::from(peer))
                    })
                    .then_some(())
            },
        );
    }

    /// Adds the public mapping, written as YAML, to the card's file.
    fn add_public_mapping(
        network: &LiveNetwork,
        machine: &LabMachine,
        card: &Card,
        public_yaml: &str,
    ) {
        let card_file = machine.scratch().directories().card_file(
            &network.name().parse().unwrap(),
            &card.name.parse().unwrap(),
        );
        let text = fs::read_to_string(&card_file).unwrap();
        fs::write(card_file, format!("{text}{public_yaml}")).unwrap();
    }

    /// The card's secret key, read from the sidecar the binary wrote beside it.
    fn card_key(network: &LiveNetwork, machine: &LabMachine, card: &Card) -> SecretKey {
        let sidecar = machine.scratch().directories().card_sidecar_file(
            &network.name().parse().unwrap(),
            &card.name.parse().unwrap(),
        );
        parse_secret_key(&fs::read_to_string(sidecar).unwrap()).unwrap()
    }

    /// The Presence of the largest size spec 3.7 allows, every field at its bound.
    fn largest_presence() -> Payload {
        let relays = (0..SPEC_RELAY_URLS_PER_ADDR).map(|relay| {
            let host_bytes = SPEC_RELAY_URL_MAX_BYTES - RELAY_URL_FRAME_BYTES;
            format!("https://{relay}{}/", "r".repeat(host_bytes - 1))
        });
        let direct = (0..SPEC_DIRECT_ADDRS_PER_ADDR).map(|segment| {
            SocketAddr::V6(SocketAddrV6::new(
                Ipv6Addr::new(
                    DOCUMENTATION_PREFIX_FIRST_SEGMENT,
                    DOCUMENTATION_PREFIX_SECOND_SEGMENT,
                    0,
                    0,
                    0,
                    0,
                    0,
                    segment.checked_add(1).unwrap(),
                ),
                LARGEST_THREE_BYTE_VARINT_PORT,
                0,
                0,
            ))
        });
        Payload::Presence(Presence {
            v: Version::CURRENT,
            card: estafette::wire::PublicKey::from_bytes([u8::MAX; 32]),
            handle: "h".repeat(SPEC_ANNOUNCED_HANDLE_MAX_CHARACTERS),
            public: vec![b'p'; SPEC_PUBLIC_MAX_BYTES],
            attached: true,
            addr: Addr::from_endpoint_report(relays, direct),
            seq: u64::MAX,
            mac: UNSET_MAC,
            sig: SignatureBytes([u8::MAX; 64]),
        })
    }

    #[test]
    fn spec_3_15_test_1_a_message_to_a_member_whose_inbox_socket_has_a_client_is_delivered_attached_as_one_frame()
     {
        let _live_host = live_host_to_itself();
        let network = LiveNetwork::from_environment();
        let mut amy = lab_member(&network, "t1-amy", &unique_handle("amy"), FIRST_SESSION);
        let mut bob = lab_member(&network, "t1-bob", &unique_handle("bob"), FIRST_SESSION);
        meet(&mut amy, &mut bob);
        let mut inbox = InboxClient::connect(&bob.claim["result"]["inbox_path"], 0);
        amy.member.peer_within(&bob.handle, PRESENCE_WAIT, |bob| {
            bob["attached"] == json!(true)
        });

        let sent = send(&mut amy, &bob.handle.clone(), BODY);

        let id = sent["result"]["id"].as_str().unwrap();
        assert_eq!(
            sent["result"],
            json!({ "id": id, "delivered": true, "attached": true })
        );
        let frame = inbox.next_frame(FRAME_WAIT);
        wait_for_time_to_pass(
            bob.member.events(),
            wall_clock_reading(),
            NO_FURTHER_FRAME_WINDOW,
        );
        assert_eq!(frame["seq"], json!(1));
        assert_eq!(frame["id"], json!(id));
        assert_eq!(frame["from"], json!(amy.handle));
        assert_eq!(frame["body"], json!(BODY));
        assert_eq!(inbox.frame_already_emitted(), None);
    }

    #[test]
    fn spec_3_15_test_2_a_message_to_a_member_with_no_inbox_client_is_delivered_unattached_and_its_inbox_tool_returns_it()
     {
        let _live_host = live_host_to_itself();
        let network = LiveNetwork::from_environment();
        let mut amy = lab_member(&network, "t2-amy", &unique_handle("amy"), FIRST_SESSION);
        let mut bob = lab_member(&network, "t2-bob", &unique_handle("bob"), FIRST_SESSION);
        meet(&mut amy, &mut bob);

        let sent = send(&mut amy, &bob.handle.clone(), BODY);
        let read = bob.member.call("inbox", &json!({}));

        let id = sent["result"]["id"].as_str().unwrap();
        assert_eq!(
            sent["result"],
            json!({ "id": id, "delivered": true, "attached": false })
        );
        assert_eq!(read["result"]["last_seq"], json!(1));
        let messages = read["result"]["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["id"], json!(id));
        assert_eq!(messages[0]["from"], json!(amy.handle));
        assert_eq!(messages[0]["body"], json!(BODY));
    }

    #[test]
    fn spec_3_15_test_4_a_member_stopped_by_the_end_of_input_is_gone_at_its_peer_within_1000_ms_and_unreachable()
     {
        let _live_host = live_host_to_itself();
        let network = LiveNetwork::from_environment();
        let mut amy = lab_member(&network, "t4-amy", &unique_handle("amy"), FIRST_SESSION);
        let mut bob = lab_member(&network, "t4-bob", &unique_handle("bob"), FIRST_SESSION);
        meet(&mut amy, &mut bob);

        let input_closed = Instant::now();
        bob.member.close_standard_input();

        assert_stopped_member_is_gone_then_unreachable(
            &mut amy.member,
            &mut bob.member,
            &bob.handle,
            input_closed,
        );
    }

    #[test]
    fn spec_3_15_test_4_a_member_stopped_with_a_tool_call_in_flight_is_gone_at_its_peer_within_1000_ms_and_unreachable()
     {
        let _live_host = live_host_to_itself();
        let network = LiveNetwork::from_environment();
        let mut amy = lab_member(&network, "t4f-amy", &unique_handle("amy"), FIRST_SESSION);
        let mut bob = lab_member(&network, "t4f-bob", &unique_handle("bob"), FIRST_SESSION);
        meet(&mut amy, &mut bob);
        let recipient_key = SecretKey::generate();
        let recipient_handle = unique_handle("carol");
        let (held_from_bob, hold) = HeldConnections::of(bob.card.id);
        let recipient = Forger::join_through_answering_direct(
            recipient_key.clone(),
            *network.keys().gate_key(),
            network.topic(),
            network.host_address(),
            |endpoint| {
                hold.before_serving(DirectServer::new(
                    NetworkKeys::clone(network.keys()),
                    IntroducedUnderItsHandle::of(
                        wire::PublicKey::from(recipient_key.public()),
                        &recipient_handle,
                    ),
                    endpoint,
                ))
            },
        );
        recipient.broadcast(presence_signed_by(
            network.keys(),
            &recipient_key,
            &recipient_handle,
            &EndpointAddr::from_parts(
                recipient_key.public(),
                [TransportAddr::Relay(network.host_relay().parse().unwrap())],
            ),
        ));
        bob.member
            .peer_within(&recipient_handle, PRESENCE_WAIT, online);

        bob.member
            .start_call(SEND_TOOL, &send_arguments(&recipient_handle, BODY));
        held_from_bob.wait_for_one(recipient.runtime(), CONNECTION_HELD_WITHIN);
        let input_closed = Instant::now();
        bob.member.close_standard_input();
        wait_for_input_ended(bob.member.events());
        held_from_bob.release();

        assert_stopped_member_is_gone_then_unreachable(
            &mut amy.member,
            &mut bob.member,
            &bob.handle,
            input_closed,
        );
        assert_send_answered_after_input_ended(bob.member.events());
    }

    #[test]
    fn spec_3_15_test_5_a_killed_member_is_unreachable_at_its_peer_within_one_neighbor_down_and_one_probe_timeout()
     {
        let _live_host = live_host_to_itself();
        let network = LiveNetwork::from_environment();
        let mut amy = lab_member(&network, "t5-amy", &unique_handle("amy"), FIRST_SESSION);
        let mut bob = lab_member(&network, "t5-bob", &unique_handle("bob"), FIRST_SESSION);
        meet(&mut amy, &mut bob);

        let killed = Instant::now();
        bob.member.kill();

        assert_killed_member_is_unreachable_then_unsendable(
            &mut amy.member,
            &bob.handle,
            killed,
            SPEC_NEIGHBOR_DOWN_AND_PROBE_WITHIN,
        );
    }

    #[test]
    fn spec_3_15_test_7_a_second_member_requesting_a_taken_handle_is_h_2_at_every_node_and_keeps_it_after_the_first_restarts()
     {
        let _live_host = live_host_to_itself();
        let network = LiveNetwork::from_environment();
        let taken = unique_handle("amy");
        let second_effective = format!("{taken}-2");
        let mut amy = timed("amy joins and claims its card", || {
            lab_member(&network, "t7-amy", &taken, FIRST_SESSION)
        });
        let mut bob = timed("bob joins and claims its card", || {
            lab_member(&network, "t7-bob", &unique_handle("bob"), FIRST_SESSION)
        });
        timed("amy and bob list each other online", || {
            meet(&mut amy, &mut bob);
        });

        let mut ann = timed(
            "ann joins and claims a card requesting amy's handle",
            || lab_member(&network, "t7-ann", &taken, FIRST_SESSION),
        );
        let at_amy = timed("amy lists ann online as <h>-2", || {
            amy.member
                .peer_within(&second_effective, PRESENCE_WAIT, online)
        });
        let at_bob = timed("bob lists ann online as <h>-2", || {
            bob.member
                .peer_within(&second_effective, PRESENCE_WAIT, online)
        });
        amy.member.close_standard_input();
        assert!(
            timed("amy exits after the end of input", || amy
                .member
                .wait_for_exit())
            .success()
        );
        let mut restarted = timed("the restarted amy starts", || amy.machine.start_server());
        let restarted_claim = timed("the restarted amy claims its card", || {
            restarted.call(INIT_TOOL, &init_arguments(&amy.card.name))
        });
        let restarted_at_ann = timed("ann lists the restarted amy online as <h>", || {
            ann.member.peer_within(&taken, PRESENCE_WAIT, online)
        });
        let own_after_restart = timed("ann's peers tool answers", || {
            ann.member.call("peers", &json!({}))
        });
        let restarted_at_bob = timed("bob lists the restarted amy online as <h>", || {
            bob.member.peer_within(&taken, PRESENCE_WAIT, online)
        });
        let ann_at_restarted = timed("the restarted amy lists ann online as <h>-2", || {
            restarted.peer_within(&second_effective, PRESENCE_WAIT, online)
        });

        assert_eq!(ann.claim["result"]["handle"], json!(second_effective));
        assert_eq!(at_amy["handle"], json!(second_effective));
        assert_eq!(at_bob["handle"], json!(second_effective));
        assert_eq!(restarted_claim["result"]["handle"], json!(taken));
        assert_eq!(restarted_at_ann["handle"], json!(taken));
        assert_eq!(restarted_at_bob["handle"], json!(taken));
        assert_eq!(ann_at_restarted["handle"], json!(second_effective));
        assert_eq!(own_after_restart["you"]["handle"], json!(second_effective));
        assert_eq!(
            timed("bob still lists ann online as <h>-2", || bob
                .member
                .peer_within(&second_effective, PRESENCE_WAIT, online))["handle"],
            json!(second_effective)
        );
    }

    #[test]
    fn spec_3_15_test_8_a_message_from_a_card_whose_presence_was_not_seen_is_accepted_and_lists_its_sender_online()
     {
        let _live_host = live_host_to_itself();
        let network = LiveNetwork::from_environment();
        let mut amy = timed("amy joins and claims its card", || {
            lab_member(&network, "t8-amy", &unique_handle("amy"), FIRST_SESSION)
        });
        let amy_address = timed("a tail prints amy's presence", || {
            address_tail_prints_for(&network, amy.card.id)
        });
        let bob_key = SecretKey::generate();
        let bob_handle = unique_handle("bob");
        let bob = timed(
            "bob, a card off the topic, serves the direct protocol",
            || {
                OffTopicSender::start(
                    network.keys(),
                    network.host_address().relay_urls().cloned(),
                    bob_key.clone(),
                    &bob_handle,
                )
            },
        );
        let sent_at = wall_clock_ms();

        let unseen_before = timed("amy's peers tool answers before bob's send", || {
            amy.member.listed_peer(&bob_handle)
        });
        let sent = timed("bob's direct send to amy", || {
            bob.send(amy_address, OFF_TOPIC_MESSAGE_ID, sent_at, BODY)
        });
        let listed_after = timed("amy's peers tool answers after bob's send", || {
            amy.member.listed_peer(&bob_handle)
        });
        let presences_of_bob_before_the_frame =
            timed("amy records the frame of bob's message", || {
                presences_accepted_before_the_frame(
                    amy.member.events(),
                    &short_id_text(&bob_key),
                    OFF_TOPIC_MESSAGE_ID,
                )
            });
        timed(
            "amy's introduce to bob is acknowledged while bob serves",
            || {
                introduce_acknowledged_by(amy.member.events(), &short_id_text(&bob_key));
            },
        );
        let listed_after_the_introduce = timed(
            "amy's peers tool answers after her introduce to bob",
            || amy.member.listed_peer(&bob_handle),
        );

        assert!(call_succeeded(&amy.claim), "{}", amy.claim);
        assert_eq!(unseen_before, None);
        assert!(sent.as_ref().is_ok_and(|ack| ack.accepted), "{sent:?}");
        assert_eq!(listed_after.unwrap()["status"], json!("online"));
        assert_eq!(presences_of_bob_before_the_frame, Vec::<u64>::new());
        assert_eq!(
            listed_after_the_introduce.unwrap()["status"],
            json!("online")
        );
    }

    #[test]
    fn spec_3_15_test_11_an_inbox_client_reconnecting_with_since_3_after_5_frames_receives_frames_4_and_5()
     {
        let _live_host = live_host_to_itself();
        let network = LiveNetwork::from_environment();
        let mut amy = lab_member(&network, "t11-amy", &unique_handle("amy"), FIRST_SESSION);
        let mut bob = lab_member(&network, "t11-bob", &unique_handle("bob"), FIRST_SESSION);
        meet(&mut amy, &mut bob);
        let bob_handle = bob.handle.clone();
        let body_of = |seq: u64| format!("message {seq}");

        let mut first_client = InboxClient::connect(&bob.claim["result"]["inbox_path"], 0);
        for seq in 1..=MESSAGES_BEFORE_RECONNECT {
            send(&mut amy, &bob_handle, &body_of(seq));
            first_client.next_frame(FRAME_WAIT);
        }
        drop(first_client);
        for seq in MESSAGES_BEFORE_RECONNECT.checked_add(1).unwrap()..=MESSAGES_IN_ALL {
            send(&mut amy, &bob_handle, &body_of(seq));
        }
        let mut reconnected = InboxClient::connect(
            &bob.claim["result"]["inbox_path"],
            MESSAGES_BEFORE_RECONNECT,
        );
        let replayed = [
            reconnected.next_frame(FRAME_WAIT),
            reconnected.next_frame(FRAME_WAIT),
        ];
        wait_for_time_to_pass(
            bob.member.events(),
            wall_clock_reading(),
            NO_FURTHER_FRAME_WINDOW,
        );

        assert_eq!(replayed[0]["seq"], json!(4));
        assert_eq!(replayed[0]["body"], json!(body_of(4)));
        assert_eq!(replayed[1]["seq"], json!(5));
        assert_eq!(replayed[1]["body"], json!(body_of(5)));
        assert_eq!(reconnected.frame_already_emitted(), None);
    }

    #[test]
    fn spec_3_15_test_14_a_broadcast_to_three_handles_one_unknown_returns_two_delivered_and_one_unknown_handle()
     {
        let _live_host = live_host_to_itself();
        let network = LiveNetwork::from_environment();
        let mut amy = lab_member(&network, "t14-amy", &unique_handle("amy"), FIRST_SESSION);
        let mut bob = lab_member(&network, "t14-bob", &unique_handle("bob"), FIRST_SESSION);
        let mut cid = lab_member(&network, "t14-cid", &unique_handle("cid"), FIRST_SESSION);
        meet(&mut amy, &mut bob);
        meet(&mut amy, &mut cid);
        let unknown = unique_handle("nobody");

        let broadcast = amy.member.call(
            "broadcast",
            &json!({ "to": [bob.handle, unknown, cid.handle], "body": BODY }),
        );
        let at_bob = bob.member.call("inbox", &json!({}));
        let at_cid = cid.member.call("inbox", &json!({}));

        let results = broadcast["result"]["results"].as_array().unwrap();
        assert_eq!(results.len(), 3, "{broadcast}");
        assert_eq!(results[0]["to"], json!(bob.handle));
        assert_eq!(results[0]["delivered"], json!(true));
        assert_eq!(results[1]["to"], json!(unknown));
        assert_eq!(results[1]["delivered"], json!(false));
        assert_eq!(results[1]["error"]["code"], json!("unknown_handle"));
        assert_eq!(results[2]["to"], json!(cid.handle));
        assert_eq!(results[2]["delivered"], json!(true));
        assert_eq!(at_bob["result"]["messages"][0]["id"], results[0]["id"]);
        assert_eq!(at_cid["result"]["messages"][0]["id"], results[2]["id"]);
    }

    #[test]
    fn spec_3_15_test_17_the_largest_presence_encodes_within_the_gossip_frame_and_the_largest_a_member_sends_arrives()
     {
        let _live_host = live_host_to_itself();
        let network = LiveNetwork::from_environment();
        let largest = wire::encode(&largest_presence()).unwrap();
        let longest_handle =
            unique_handle(&"a".repeat(SPEC_REQUESTED_HANDLE_MAX_CHARACTERS - HANDLE_TAG_LETTERS));
        let notes = "n".repeat(
            SPEC_PUBLIC_MAX_BYTES - COMPACT_JSON_MAPPING_FRAME_BYTES - PUBLIC_NOTES_KEY.len(),
        );
        let machine = LabMachine::joined("t17-amy", &network);
        let card = machine
            .scratch()
            .create_card("t17-amy-card", &longest_handle);
        add_public_mapping(
            &network,
            &machine,
            &card,
            &format!("public:\n  {PUBLIC_NOTES_KEY}: {notes}\n"),
        );
        let witness = Forger::join_through(
            SecretKey::generate(),
            *network.keys().gate_key(),
            network.topic(),
            network.host_address(),
        );
        let mut amy = machine.start_server();
        let claim = amy.call(INIT_TOOL, &init_arguments(&card.name));
        let mut bob = lab_member(&network, "t17-bob", &unique_handle("bob"), FIRST_SESSION);

        let at_bob = bob
            .member
            .peer_within(&longest_handle, PRESENCE_WAIT, online);
        let arrived = witness.wait_for_received(
            &format!("{PRESENCE_PAYLOAD_KIND} of the card of {longest_handle}"),
            PRESENCE_WAIT,
            |bytes| is_presence_of_card(bytes, card.id),
        );

        assert_eq!(largest.len(), SPEC_LARGEST_PRESENCE_BYTES);
        assert!(largest.len() <= SPEC_PRESENCE_MAX_FRAMED_BYTES);
        assert!(call_succeeded(&claim), "{claim}");
        assert!(
            arrived.len() <= SPEC_PRESENCE_MAX_FRAMED_BYTES,
            "the member's Presence arrived as {} bytes",
            arrived.len()
        );
        let Payload::Presence(presence) = wire::decode(&arrived).unwrap() else {
            panic!("the awaited payload decodes as a Presence")
        };
        assert_eq!(presence.handle.len(), SPEC_REQUESTED_HANDLE_MAX_CHARACTERS);
        assert_eq!(presence.public.len(), SPEC_PUBLIC_MAX_BYTES);
        assert_eq!(at_bob["public"], json!({ PUBLIC_NOTES_KEY: notes }));
    }

    #[test]
    fn spec_3_15_test_17_a_payload_is_taken_for_the_presence_of_a_card_only_when_it_is_a_presence_of_that_card()
     {
        let card = SecretKey::from_bytes(&[PRESENCE_CARD_SEED; 32]).public();
        let other_card = SecretKey::from_bytes(&[OTHER_PRESENCE_CARD_SEED; 32]).public();
        let Payload::Presence(mut presence) = largest_presence() else {
            panic!("the largest presence is a Presence")
        };
        presence.card = wire::PublicKey::from(card);
        let bytes = wire::encode(&Payload::Presence(presence)).unwrap();

        assert!(is_presence_of_card(&bytes, card));
        assert!(!is_presence_of_card(&bytes, other_card));
        assert!(!is_presence_of_card(NOT_A_PAYLOAD, card));
    }

    /// Whether the payload decodes as a Presence of the card.
    fn is_presence_of_card(bytes: &[u8], card: EndpointId) -> bool {
        matches!(
            wire::decode(bytes),
            Ok(Payload::Presence(presence)) if presence.card == wire::PublicKey::from(card)
        )
    }

    #[test]
    fn spec_3_15_test_18_a_killed_member_restarted_with_its_card_is_delivered_to_within_1_s_of_its_new_presence()
     {
        let _live_host = live_host_to_itself();
        let network = LiveNetwork::from_environment();
        let mut amy = timed("amy joins and claims its card", || {
            lab_member(&network, "t18-amy", &unique_handle("amy"), FIRST_SESSION)
        });
        let mut bob = timed("bob joins and claims its card", || {
            lab_member(&network, "t18-bob", &unique_handle("bob"), FIRST_SESSION)
        });
        timed("amy and bob list each other online", || {
            meet(&mut amy, &mut bob);
        });
        let bob_handle = bob.handle.clone();
        assert_eq!(
            timed("amy's send to bob before the kill", || send(
                &mut amy,
                &bob_handle,
                BODY
            ))["result"]["delivered"],
            json!(true)
        );

        bob.member.kill();
        let killed_ms = wall_clock_reading();
        let mut restarted = timed("the restarted bob starts", || bob.machine.start_server());
        let claim = timed("the restarted bob claims its card", || {
            restarted.call(INIT_TOOL, &init_arguments(&bob.card.name))
        });
        let new_presence = timed("amy accepts the restarted bob's new presence", || {
            new_presence_accepted(amy.member.events(), bob.card.id, killed_ms)
        });
        let sent = timed("amy's send to the restarted bob", || {
            send(&mut amy, &bob_handle, BODY)
        });

        assert!(call_succeeded(&claim), "{claim}");
        assert_eq!(sent["result"]["delivered"], json!(true), "{sent}");
        assert_acknowledged_promptly_after(amy.member.events(), &new_presence, &sent);
    }

    #[test]
    fn spec_3_15_test_20_a_replayed_earlier_presence_changes_nothing_and_after_departure_leaves_the_member_gone()
     {
        let _live_host = live_host_to_itself();
        let network = LiveNetwork::from_environment();
        let mut amy = lab_member(&network, "t20-amy", &unique_handle("amy"), FIRST_SESSION);
        let bob_handle = unique_handle("bob");
        let bob_machine = LabMachine::joined("t20-bob", &network);
        let bob_card = bob_machine
            .scratch()
            .create_card("t20-bob-card", &bob_handle);
        let bob_key = card_key(&network, &bob_machine, &bob_card);
        let earlier_seq = wall_clock_ms();
        let earlier_through_the_host_seq = earlier_seq + 1;
        let earlier = presence_signed_by_at(
            network.keys(),
            &bob_key,
            &bob_handle,
            &EndpointAddr::from_parts(bob_card.id, []),
            earlier_seq,
        );
        let earlier_through_the_host = presence_signed_by_at(
            network.keys(),
            &bob_key,
            &bob_handle,
            &EndpointAddr::from_parts(
                bob_card.id,
                [TransportAddr::Relay(network.host_relay().parse().unwrap())],
            ),
            earlier_through_the_host_seq,
        );
        let mut bob = bob_machine.start_server();
        let claim = bob.call(
            INIT_TOOL,
            &init_arguments_describing(&bob_card.name, SECOND_SESSION),
        );
        let before_replay = amy.member.peer_within(&bob_handle, PRESENCE_WAIT, online);
        let replayer = Forger::join_through(
            SecretKey::generate(),
            *network.keys().gate_key(),
            network.topic(),
            network.host_address(),
        );
        let marker = SecretKey::generate();
        let marker_handle = unique_handle("marker");

        replayer.broadcast(earlier);
        replayer.broadcast(presence_signed_by(
            network.keys(),
            &marker,
            &marker_handle,
            &EndpointAddr::from_parts(marker.public(), []),
        ));
        amy.member
            .peer_within(&marker_handle, PRESENCE_WAIT, |_marker| true);
        replay_dropped_by(&amy, &bob_key, earlier_seq);
        let after_replay = amy
            .member
            .peer_within(&bob_handle, PRESENCE_WAIT, |_bob| true);
        bob.close_standard_input();
        amy.member.peer_within(&bob_handle, PRESENCE_WAIT, gone);
        replayer.broadcast(earlier_through_the_host);
        replay_dropped_by(&amy, &bob_key, earlier_through_the_host_seq);
        let after_departure_replay = amy
            .member
            .peer_within(&bob_handle, PRESENCE_WAIT, |_bob| true);

        assert!(call_succeeded(&claim), "{claim}");
        assert_eq!(
            before_replay["public"],
            json!({ "description": SECOND_SESSION })
        );
        assert_eq!(after_replay["public"], before_replay["public"]);
        assert_eq!(after_replay["status"], json!("online"));
        assert_eq!(after_departure_replay["status"], json!("gone"));
    }
}
