use std::fmt;
use std::time::Duration;

use iroh::{EndpointId, PublicKey, SecretKey};
use iroh_gossip::api::{ApiError, Event, GossipReceiver, GossipSender, JoinOptions};
use iroh_gossip::{Gossip, TopicId};
use tokio::time::Instant;

use crate::clock::{MonotonicClock, later_by};
use crate::crypto::NetworkKeys;
use crate::payload::{
    OpenedPayload, PayloadRefusal, SealError, open_described_payload, seal_payload,
};
use crate::stream_items::StreamExt;
use crate::wire::Payload;

pub(crate) const JOIN_TIMEOUT: Duration = Duration::from_millis(5000);

/// What the node learns from the gossip topic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GossipEvent {
    Joined,
    JoinTimedOut,
    NeighborUp(EndpointId),
    NeighborDown(EndpointId),
    Payload(Box<OpenedPayload>),
}

/// Why the topic failed the node: a payload that would not seal, a topic error, or a lag.
#[derive(Debug)]
pub enum GossipError {
    Seal(SealError),
    Topic(ApiError),
    Lagged,
}

impl fmt::Display for GossipError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Seal(source) => source.fmt(formatter),
            Self::Topic(source) => source.fmt(formatter),
            Self::Lagged => {
                formatter.write_str("the topic dropped this node for reading its events too slowly")
            }
        }
    }
}

impl std::error::Error for GossipError {}

/// The network's gossip topic, joined, handing the node only payloads that passed verification.
pub struct NetworkTopic {
    sender: GossipSender,
    receiver: GossipReceiver,
    keys: NetworkKeys,
    owner: PublicKey,
    join_progress: JoinProgress,
    monotonic: MonotonicClock,
}

/// How far the topic has come in joining: awaiting its first neighbor until the timeout, timed out, joined with a neighbor-up still to report, or joined.
#[derive(Clone, Copy)]
enum JoinProgress {
    AwaitingFirstNeighbor { timed_out_at: Instant },
    TimedOut,
    JoinedWithNeighborUpToReport(EndpointId),
    Joined,
}

impl NetworkTopic {
    /// Subscribes to the network's topic with the known hosts as bootstrap, counting the join timeout on the monotonic clock from its reading as the join starts.
    ///
    /// # Errors
    /// `GossipError::Topic` when the gossip actor is gone.
    pub async fn join(
        gossip: &Gossip,
        keys: NetworkKeys,
        owner: PublicKey,
        bootstrap: Vec<EndpointId>,
        monotonic: MonotonicClock,
    ) -> Result<Self, GossipError> {
        let started = monotonic.now();
        let topic_id = TopicId::from_bytes(*keys.topic_id().as_bytes());
        let topic = gossip
            .subscribe_with_opts(topic_id, JoinOptions::with_bootstrap(bootstrap))
            .await
            .map_err(GossipError::Topic)?;
        let (sender, receiver) = topic.split();
        Ok(Self {
            sender,
            receiver,
            keys,
            owner,
            join_progress: JoinProgress::AwaitingFirstNeighbor {
                timed_out_at: later_by(started, JOIN_TIMEOUT),
            },
            monotonic,
        })
    }

    /// Asks the gossip layer to join the topic through the nodes too, keeping every neighbor there is.
    ///
    /// # Errors
    /// `GossipError::Topic` when the gossip actor is gone.
    pub(crate) async fn join_through(&self, nodes: Vec<EndpointId>) -> Result<(), GossipError> {
        self.sender
            .join_peers(nodes)
            .await
            .map_err(GossipError::Topic)
    }

    /// Signs, macs and broadcasts the payload, refusing one past the gossip frame limit.
    ///
    /// # Errors
    /// `GossipError::Seal` for an oversize or unsignable payload, `GossipError::Topic` when the gossip actor is gone.
    pub async fn broadcast(&self, signer: &SecretKey, payload: Payload) -> Result<(), GossipError> {
        let sealed = seal_payload(&self.keys, signer, payload).map_err(GossipError::Seal)?;
        self.sender
            .broadcast(sealed.into())
            .await
            .map_err(GossipError::Topic)
    }

    /// The next event of the topic, one it has brought before a join timeout that has run out, an error naming why the topic failed, or none once the topic has closed cleanly, handing each payload the payload layer drops on the way to `record_drop`.
    pub async fn next_event_recording_drops(
        &mut self,
        record_drop: &(dyn Fn(PayloadRefusal) + Send + Sync),
    ) -> Option<Result<GossipEvent, GossipError>> {
        loop {
            let incoming = match self.join_progress {
                JoinProgress::JoinedWithNeighborUpToReport(neighbor) => {
                    self.join_progress = JoinProgress::Joined;
                    return Some(Ok(GossipEvent::NeighborUp(neighbor)));
                }
                JoinProgress::AwaitingFirstNeighbor { timed_out_at } => {
                    tokio::select! {
                        biased;
                        incoming = self.receiver.next() => incoming,
                        () = self.monotonic.reached(timed_out_at) => {
                            self.join_progress = JoinProgress::TimedOut;
                            return Some(Ok(GossipEvent::JoinTimedOut));
                        }
                    }
                }
                JoinProgress::TimedOut | JoinProgress::Joined => self.receiver.next().await,
            };
            let event = match incoming? {
                Ok(event) => event,
                Err(source) => return Some(Err(GossipError::Topic(source))),
            };
            if let Some(surfaced) = self.surface(event, record_drop) {
                return Some(surfaced);
            }
        }
    }

    /// What the node learns from one gossip event, none for a payload the payload layer dropped.
    fn surface(
        &mut self,
        event: Event,
        record_drop: &(dyn Fn(PayloadRefusal) + Send + Sync),
    ) -> Option<Result<GossipEvent, GossipError>> {
        match event {
            Event::NeighborUp(neighbor) => Some(Ok(self.announce_neighbor_up(neighbor))),
            Event::NeighborDown(neighbor) => Some(Ok(GossipEvent::NeighborDown(neighbor))),
            Event::Received(message) => {
                match open_described_payload(&self.keys, &self.owner, &message.content) {
                    Ok(payload) => Some(Ok(GossipEvent::Payload(Box::new(payload)))),
                    Err(refusal) => {
                        record_drop(refusal);
                        None
                    }
                }
            }
            Event::Lagged => Some(Err(GossipError::Lagged)),
        }
    }

    /// The event a neighbor-up becomes: the join itself for the first neighbor, whose own neighbor-up follows, else the neighbor-up.
    const fn announce_neighbor_up(&mut self, neighbor: EndpointId) -> GossipEvent {
        match self.join_progress {
            JoinProgress::AwaitingFirstNeighbor { .. } | JoinProgress::TimedOut => {
                self.join_progress = JoinProgress::JoinedWithNeighborUpToReport(neighbor);
                GossipEvent::Joined
            }
            JoinProgress::JoinedWithNeighborUpToReport(_) | JoinProgress::Joined => {
                GossipEvent::NeighborUp(neighbor)
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::clock::RuntimeClock;
    use crate::crypto::{
        KEY_LEN, MAC_LEN, Mac, NetworkSecret, SignedPayloadKind, sign_host_certificate,
    };
    use crate::event::{RunRecord, TransportEvent};
    use crate::net::endpoint::{BoundEndpoint, NodeEndpoint};
    use crate::payload::{PayloadDropRule, PayloadFacts, PayloadStamp, ZERO_MAC};
    use crate::test_clocks::StandingClock;
    use crate::test_waits::{
        OrFailTheTest, WaitMissed, answered_within, found_within, next_recorded, recorded_events,
        secret_key, unexpectedly_found_within,
    };
    use crate::wire::{
        self, Addr, Departure, Infrastructure, Presence, SignatureBytes, Version, WireRelayUrl,
        encode,
    };
    use iroh::Signature;
    use iroh::endpoint::WeakConnectionHandle;
    use iroh_gossip::ALPN as GOSSIP_ALPN;
    use tokio::task::JoinHandle;

    impl NetworkTopic {
        /// Broadcasts the bytes as they are, so a test can send what no sealing would produce.
        ///
        /// # Errors
        /// `GossipError::Topic` when the gossip actor is gone.
        pub(crate) async fn broadcast_bytes(&self, bytes: Vec<u8>) -> Result<(), GossipError> {
            self.sender
                .broadcast(bytes.into())
                .await
                .map_err(GossipError::Topic)
        }

        /// The next event of the topic, an error naming why the topic failed, or none once the topic has closed cleanly.
        pub(crate) async fn next_event(&mut self) -> Option<Result<GossipEvent, GossipError>> {
            self.next_event_recording_drops(&|_dropped| {}).await
        }
    }

    const NETWORK_SECRET: NetworkSecret = NetworkSecret::from_bytes([9; KEY_LEN]);
    const OWNER_SEED: u8 = 40;
    const FIRST_SEED: u8 = 41;
    const SECOND_SEED: u8 = 42;
    const OUTSIDER_SEED: u8 = 43;
    const HOST_SEED: u8 = 44;
    const IMPOSTOR_OWNER_SEED: u8 = 45;
    const ABSENT_BOOTSTRAP_SEED: u8 = 46;
    const OUTSIDER_SECRET: NetworkSecret = NetworkSecret::from_bytes([10; KEY_LEN]);
    const HOST_RELAY: &str = "https://relay.example/";
    const EVENTS_PAST_THE_SUBSCRIPTION_CAPACITY: u64 = 4000;
    const LAG_WAIT: Duration = Duration::from_secs(30);
    const DELIVERY_WAIT: Duration = Duration::from_secs(60);
    /// The 5 s a gossip topic waits for a neighbor before its join timeout (spec 3.14).
    pub const SPEC_JOIN_TIMEOUT: Duration = Duration::from_millis(5000);
    /// The time from one round of dials of the registry's cards to the next (`spec/network-on-one-machine.md` decision 3).
    pub const SPEC_REGISTRY_ROUND_INTERVAL: Duration = Duration::from_millis(3000);
    const JOIN_TIMEOUT_SLACK: Duration = Duration::from_millis(1000);
    const JUST_UNDER: Duration = Duration::from_millis(1);
    /// How long past its join timeout the outsider is shown to take nothing more from the topic.
    const NOTHING_MORE_WITHIN: Duration = Duration::from_millis(500);
    const OVERSIZE_PUBLIC_BYTES: usize = 4000;
    const EVENT_WAIT: Duration = Duration::from_millis(8000);
    /// The bound of the look for the drop and the next good Presence, as long as the wait for that Presence and the half second of silence after it that the look replaces.
    const DROPPED_AND_ARRIVED_WITHIN: Duration = EVENT_WAIT.saturating_add(NOTHING_MORE_WITHIN);
    const GATE_CLOSED_EVENT: &str = "transport.gate_closed";
    const FORGED_DEPARTURE_SEQ: u64 = 3;
    const UNCERTIFIED_RECORD_TS: u64 = 1_700_000_000;

    fn keys() -> NetworkKeys {
        NetworkKeys::derive(&NETWORK_SECRET)
    }

    struct Member {
        node: NodeEndpoint,
        gossip: Gossip,
        /// Every gossip connection the member accepted, held no longer than gossip holds it.
        accepted: AcceptedConnections,
        _accepting: JoinHandle<()>,
    }

    type AcceptedConnections = Arc<Mutex<Vec<WeakConnectionHandle>>>;

    async fn bind_member(seed: u8) -> Member {
        bind_member_with_gate_of(seed, &NETWORK_SECRET, Arc::new(|_event| {})).await
    }

    /// A member whose gate proves the secret and hands each gossip connection it closes to the record as `transport.gate_closed`.
    async fn bind_member_with_gate_of(
        seed: u8,
        secret: &NetworkSecret,
        gate_closings: RunRecord,
    ) -> Member {
        let node = NodeEndpoint::bind(
            secret_key(seed),
            *NetworkKeys::derive(secret).gate_key(),
            crate::net::way_to_relays::WayOut::default(),
            move |nonce: &mut [u8; KEY_LEN]| *nonce = [seed; KEY_LEN],
            move |failure| gate_closings(TransportEvent::GateClosed(failure).into()),
            crate::net::direct::tests::unrecorded_register(),
            crate::net::placement::EndpointPlacement::default(),
        )
        .await
        .unwrap();
        let gossip = node.endpoint().spawn_gossip();
        let accepted = AcceptedConnections::default();
        let accepting = tokio::spawn(accept_gossip(
            node.endpoint().clone(),
            gossip.clone(),
            Arc::clone(&accepted),
        ));
        Member {
            node,
            gossip,
            accepted,
            _accepting: accepting,
        }
    }

    async fn accept_gossip(endpoint: BoundEndpoint, gossip: Gossip, accepted: AcceptedConnections) {
        while let Some(incoming) = endpoint.accept().await {
            let Ok(connection) = incoming.await else {
                continue;
            };
            if connection.alpn() == GOSSIP_ALPN {
                accepted.lock().unwrap().push(connection.weak_handle());
                gossip.handle_connection(connection).await.unwrap();
            }
        }
    }

    fn teach_address(learner: &Member, known: &Member) {
        learner.node.replace_address(known.node.endpoint().addr());
    }

    async fn join_topic(member: &Member, bootstrap: Vec<EndpointId>) -> NetworkTopic {
        join_topic_on(member, bootstrap, Arc::new(RuntimeClock)).await
    }

    /// The member's topic, its join timeout counted on the handed clock.
    async fn join_topic_on(
        member: &Member,
        bootstrap: Vec<EndpointId>,
        monotonic: MonotonicClock,
    ) -> NetworkTopic {
        NetworkTopic::join(
            &member.gossip,
            keys(),
            secret_key(OWNER_SEED).public(),
            bootstrap,
            monotonic,
        )
        .await
        .unwrap()
    }

    /// What the pick makes of the first event of the topic it takes, failing the test when none comes within the wait for an event.
    pub async fn event_where<T>(
        topic: &mut NetworkTopic,
        mut pick: impl FnMut(GossipEvent) -> Option<T>,
    ) -> T {
        answered_within(EVENT_WAIT, "the picked gossip event", async {
            loop {
                let event = topic.next_event().await.unwrap().unwrap();
                if let Some(picked) = pick(event) {
                    return picked;
                }
            }
        })
        .await
        .or_fail_the_test()
    }

    async fn joined(topic: &mut NetworkTopic) {
        event_where(topic, |event| (event == GossipEvent::Joined).then_some(())).await;
    }

    async fn next_payload(topic: &mut NetworkTopic) -> Payload {
        event_where(topic, |event| match event {
            GossipEvent::Payload(payload) => Some(Payload::from(*payload)),
            GossipEvent::Joined
            | GossipEvent::JoinTimedOut
            | GossipEvent::NeighborUp(_)
            | GossipEvent::NeighborDown(_) => None,
        })
        .await
    }

    fn presence_of(seed: u8, handle: &str, seq: u64) -> Payload {
        Payload::Presence(Presence {
            v: Version::CURRENT,
            card: wire::WirePublicKey::from(secret_key(seed).public()),
            handle: handle.to_owned(),
            public: b"{}".to_vec(),
            attached: true,
            addr: Addr::from_endpoint_report([HOST_RELAY.to_owned()], std::iter::empty()),
            seq,
            mac: ZERO_MAC,
            sig: SignatureBytes([0; 64]),
        })
    }

    fn presence_in(payload: Payload) -> Presence {
        let Payload::Presence(presence) = payload else {
            panic!("a presence was expected");
        };
        presence
    }

    fn forged_departure(signature: SignatureBytes, mac_of: impl Fn(&[u8]) -> Mac) -> Vec<u8> {
        let unsealed = Departure {
            v: Version::CURRENT,
            card: wire::WirePublicKey::from(secret_key(FIRST_SEED).public()),
            seq: FORGED_DEPARTURE_SEQ,
            mac: ZERO_MAC,
            sig: signature,
        };
        let mac = mac_of(&encode(&Payload::Departure(unsealed.clone())).unwrap());
        encode(&Payload::Departure(Departure { mac, ..unsealed })).unwrap()
    }

    fn uncertified_infrastructure() -> Payload {
        Payload::Infrastructure(Infrastructure {
            v: Version::CURRENT,
            host: wire::WirePublicKey::from(secret_key(HOST_SEED).public()),
            relay: WireRelayUrl::try_from(HOST_RELAY.to_owned()).unwrap(),
            addr: Addr::from_endpoint_report([HOST_RELAY.to_owned()], std::iter::empty()),
            ts: UNCERTIFIED_RECORD_TS,
            cert: SignatureBytes(
                sign_host_certificate(
                    &secret_key(IMPOSTOR_OWNER_SEED),
                    &secret_key(HOST_SEED).public(),
                )
                .to_bytes(),
            ),
            mac: ZERO_MAC,
            sig: SignatureBytes([0; 64]),
        })
    }

    struct JoinedPair {
        first_topic: NetworkTopic,
        second_topic: NetworkTopic,
        first: Member,
        _second: Member,
    }

    async fn joined_pair() -> JoinedPair {
        let first = bind_member(FIRST_SEED).await;
        let second = bind_member(SECOND_SEED).await;
        teach_address(&second, &first);
        let mut first_topic = join_topic(&first, Vec::new()).await;
        let mut second_topic = join_topic(&second, vec![first.node.endpoint().id()]).await;
        joined(&mut first_topic).await;
        joined(&mut second_topic).await;
        JoinedPair {
            first_topic,
            second_topic,
            first,
            _second: second,
        }
    }

    /// Calls `broadcast` with the sequence number of each Presence of a flood that no subscription of one gossip instance can hold unread, every number below `end`.
    pub async fn presence_flood_below(end: u64, broadcast: impl AsyncFn(u64)) {
        for seq in end.saturating_sub(EVENTS_PAST_THE_SUBSCRIPTION_CAPACITY)..end {
            broadcast(seq).await;
        }
    }

    /// Waits until the gossip instance has received the whole flood, failing the test with the wait's name when the bound runs out first.
    pub async fn flood_received_by(gossip: &Gossip) {
        floods_received_by(gossip, 1).await;
    }

    /// Waits until the gossip instance has received that many whole floods, one after another, failing the test with the wait's name when the bound runs out first.
    pub async fn floods_received_by(gossip: &Gossip, floods: u64) {
        received_data_messages_within(
            gossip,
            EVENTS_PAST_THE_SUBSCRIPTION_CAPACITY.saturating_mul(floods),
            DELIVERY_WAIT,
        )
        .await
        .or_fail_the_test();
    }

    /// Waits until the gossip instance has received the data messages, failing with what was awaited and the bound when the bound runs out first.
    async fn received_data_messages_within(
        gossip: &Gossip,
        data_messages: u64,
        within: Duration,
    ) -> Result<(), WaitMissed> {
        let awaited = format!("{data_messages} data messages received by the member");
        found_within(within, &awaited, async || {
            (gossip.metrics().msgs_data_recv.get() >= data_messages).then_some(())
        })
        .await
    }

    /// What the payload layer records when it drops the forged Departure under the rule.
    fn forged_departure_dropped_by(rule: PayloadDropRule) -> PayloadRefusal {
        PayloadRefusal {
            facts: Some(PayloadFacts {
                kind: SignedPayloadKind::Departure,
                signer: wire::WirePublicKey::from(secret_key(FIRST_SEED).public()),
                stamp: PayloadStamp::Seq(FORGED_DEPARTURE_SEQ),
            }),
            rule,
        }
    }

    /// Sends the forged bytes and then a good Presence, and proves the node took the Presence alone and dropped the forged bytes as `dropped_as` on the way.
    async fn dropped_while_the_next_good_presence_arrives(
        forged: Vec<u8>,
        dropped_as: PayloadRefusal,
    ) {
        let JoinedPair {
            mut first_topic,
            second_topic,
            ..
        } = joined_pair().await;
        second_topic.sender.broadcast(forged.into()).await.unwrap();
        second_topic
            .broadcast(&secret_key(SECOND_SEED), presence_of(SECOND_SEED, "bob", 8))
            .await
            .unwrap();
        let drops = Mutex::new(Vec::new());
        let record_drop = |refusal: PayloadRefusal| drops.lock().unwrap().push(refusal);
        let mut arrived = Vec::new();

        let dropped_and_arrived = found_within(
            DROPPED_AND_ARRIVED_WITHIN,
            "drop of the forged payload and arrival of the next good presence",
            async || {
                if let Some(Ok(GossipEvent::Payload(payload))) =
                    first_topic.next_event_recording_drops(&record_drop).await
                {
                    arrived.push(Payload::from(*payload));
                }
                let dropped = drops.lock().unwrap().contains(&dropped_as);
                (arrived.len() > 1 || dropped && arrived.len() == 1).then_some(())
            },
        )
        .await;

        assert!(
            arrived.len() <= 1,
            "a payload other than the next good presence reached the node: {arrived:?}"
        );
        dropped_and_arrived.unwrap_or_else(|missed| {
            panic!(
                "{missed}: the node was to drop {dropped_as:?}; it took {arrived:?} and dropped {:?}",
                drops.lock().unwrap()
            )
        });
        assert_eq!(
            presence_in(arrived.remove(0)).card,
            wire::WirePublicKey::from(secret_key(SECOND_SEED).public())
        );
    }

    /// How often a test has a neighbor wait untold as a topic's join timeout runs out, enough that a choice at random between the two shows.
    const TIMEOUTS_BESIDE_A_NEIGHBOR: usize = 24;

    #[tokio::test]
    async fn spec_3_8_a_topic_that_gained_a_neighbor_while_nobody_read_it_tells_the_join_and_no_timeout()
     {
        for round in 1..=TIMEOUTS_BESIDE_A_NEIGHBOR {
            let first = bind_member(FIRST_SEED).await;
            let second = bind_member(SECOND_SEED).await;
            teach_address(&second, &first);
            let clock = StandingClock::standing_now();
            let _firsts_topic = join_topic(&first, vec![]).await;
            let mut topic =
                join_topic_on(&second, vec![first.node.endpoint().id()], clock.monotonic()).await;
            let mut second_reader = join_topic(&second, Vec::new()).await;
            joined(&mut second_reader).await;

            clock.move_forward(SPEC_JOIN_TIMEOUT);

            let told = answered_within(EVENT_WAIT, "first event of the topic", topic.next_event())
                .await
                .or_fail_the_test()
                .unwrap()
                .unwrap();
            assert_eq!(told, GossipEvent::Joined, "round {round}");
        }
    }

    #[tokio::test]
    async fn test_10_payload_with_a_valid_mac_and_a_signature_that_does_not_verify_never_reaches_the_node()
     {
        let keys = keys();
        let forged = forged_departure(SignatureBytes([5; 64]), |zeroed| keys.mac(zeroed));

        dropped_while_the_next_good_presence_arrives(
            forged,
            forged_departure_dropped_by(PayloadDropRule::SignatureMismatch),
        )
        .await;
    }

    #[tokio::test]
    async fn spec_3_7_payload_with_a_wrong_mac_never_reaches_the_node() {
        let mut wrong_mac = seal_payload(
            &keys(),
            &secret_key(FIRST_SEED),
            Payload::Departure(Departure {
                v: Version::CURRENT,
                card: wire::WirePublicKey::from(secret_key(FIRST_SEED).public()),
                seq: FORGED_DEPARTURE_SEQ,
                mac: ZERO_MAC,
                sig: SignatureBytes([0; 64]),
            }),
        )
        .unwrap();
        let mac_first_byte = wrong_mac.len() - Signature::LENGTH - MAC_LEN;
        wrong_mac[mac_first_byte] ^= 1;

        dropped_while_the_next_good_presence_arrives(
            wrong_mac,
            forged_departure_dropped_by(PayloadDropRule::MacMismatch),
        )
        .await;
    }

    #[tokio::test]
    async fn test_27_infrastructure_of_a_host_the_owner_never_certified_never_reaches_the_node() {
        let sealed = seal_payload(
            &keys(),
            &secret_key(HOST_SEED),
            uncertified_infrastructure(),
        )
        .unwrap();

        dropped_while_the_next_good_presence_arrives(
            sealed,
            PayloadRefusal {
                facts: Some(PayloadFacts {
                    kind: SignedPayloadKind::Infrastructure,
                    signer: wire::WirePublicKey::from(secret_key(HOST_SEED).public()),
                    stamp: PayloadStamp::Ts(UNCERTIFIED_RECORD_TS),
                }),
                rule: PayloadDropRule::HostNotCertified,
            },
        )
        .await;
    }

    #[tokio::test]
    async fn spec_3_7_broadcast_past_the_gossip_frame_fails_and_leaves_the_link_alive() {
        let JoinedPair {
            mut first_topic,
            second_topic,
            ..
        } = joined_pair().await;
        let oversize = Payload::Presence(Presence {
            public: vec![1; OVERSIZE_PUBLIC_BYTES],
            ..presence_in(presence_of(SECOND_SEED, "bob", 9))
        });

        let refused = second_topic
            .broadcast(&secret_key(SECOND_SEED), oversize)
            .await;
        second_topic
            .broadcast(
                &secret_key(SECOND_SEED),
                presence_of(SECOND_SEED, "bob", 10),
            )
            .await
            .unwrap();

        assert!(matches!(
            refused,
            Err(GossipError::Seal(SealError::OverGossipFrame { .. }))
        ));
        let arrived = presence_in(next_payload(&mut first_topic).await);
        assert_eq!(arrived.seq, 10);
    }

    #[tokio::test]
    async fn spec_3_14_join_without_a_neighbor_reports_a_timeout_at_5_seconds() {
        let lonely = bind_member(FIRST_SEED).await;
        let absent = secret_key(ABSENT_BOOTSTRAP_SEED).public();
        let started = Instant::now();
        let mut topic = NetworkTopic::join(
            &lonely.gossip,
            keys(),
            secret_key(OWNER_SEED).public(),
            vec![absent],
            Arc::new(RuntimeClock),
        )
        .await
        .unwrap();

        let event = topic.next_event().await.unwrap().unwrap();

        assert_eq!(event, GossipEvent::JoinTimedOut);
        assert!(started.elapsed() >= SPEC_JOIN_TIMEOUT);
        assert!(started.elapsed() < SPEC_JOIN_TIMEOUT + JOIN_TIMEOUT_SLACK);
    }

    #[tokio::test]
    async fn spec_3_14_join_timeout_ends_once_the_handed_clock_reads_5_s_past_the_join() {
        let lonely = bind_member(FIRST_SEED).await;
        let absent = secret_key(ABSENT_BOOTSTRAP_SEED).public();
        let clock = StandingClock::standing_an_hour_ahead();
        let mut topic = NetworkTopic::join(
            &lonely.gossip,
            keys(),
            secret_key(OWNER_SEED).public(),
            vec![absent],
            clock.monotonic(),
        )
        .await
        .unwrap();

        clock.move_forward(SPEC_JOIN_TIMEOUT.saturating_sub(JUST_UNDER));
        let just_before =
            unexpectedly_found_within(Duration::ZERO, async || Some(topic.next_event().await))
                .await;
        clock.move_forward(JUST_UNDER);
        let at_the_timeout = answered_within(
            JOIN_TIMEOUT_SLACK,
            "event of the topic once the handed clock read the join timeout",
            topic.next_event(),
        )
        .await
        .or_fail_the_test();

        assert!(just_before.is_none(), "{just_before:?}");
        assert_eq!(at_the_timeout.unwrap().unwrap(), GossipEvent::JoinTimedOut);
    }

    #[tokio::test]
    async fn spec_3_7_neighbor_up_follows_joined_and_neighbor_down_follows_a_shutdown() {
        let first = bind_member(FIRST_SEED).await;
        let second = bind_member(SECOND_SEED).await;
        teach_address(&second, &first);
        let mut first_topic = join_topic(&first, Vec::new()).await;
        let _second_topic = join_topic(&second, vec![first.node.endpoint().id()]).await;
        let second_id = second.node.endpoint().id();

        let first_event = event_where(&mut first_topic, Some).await;
        let second_event = event_where(&mut first_topic, Some).await;
        second.gossip.shutdown().await.unwrap();
        let down = event_where(&mut first_topic, |event| {
            matches!(event, GossipEvent::NeighborDown(_)).then_some(event)
        })
        .await;

        assert_eq!(first_event, GossipEvent::Joined);
        assert_eq!(second_event, GossipEvent::NeighborUp(second_id));
        assert_eq!(down, GossipEvent::NeighborDown(second_id));
    }

    #[tokio::test]
    async fn test_21_node_holding_the_topic_id_but_not_the_secret_gets_no_neighbor_and_no_payload()
    {
        let (member_gate, mut closed_at_the_members_gate) = recorded_events();
        let (outsider_gate, mut closed_at_the_outsiders_gate) = recorded_events();
        let member = bind_member_with_gate_of(FIRST_SEED, &NETWORK_SECRET, member_gate).await;
        let outsider =
            bind_member_with_gate_of(OUTSIDER_SEED, &OUTSIDER_SECRET, outsider_gate).await;
        teach_address(&outsider, &member);
        teach_address(&member, &outsider);
        let outsider_clock = StandingClock::standing_an_hour_ahead();
        let member_topic = join_topic(&member, vec![outsider.node.endpoint().id()]).await;
        let mut outsider_topic = join_topic_on(
            &outsider,
            vec![member.node.endpoint().id()],
            outsider_clock.monotonic(),
        )
        .await;
        member_topic
            .broadcast(&secret_key(FIRST_SEED), presence_of(FIRST_SEED, "amy", 1))
            .await
            .unwrap();

        next_recorded(&mut closed_at_the_members_gate, GATE_CLOSED_EVENT)
            .await
            .or_fail_the_test();
        next_recorded(&mut closed_at_the_outsiders_gate, GATE_CLOSED_EVENT)
            .await
            .or_fail_the_test();
        outsider_clock.move_forward(SPEC_JOIN_TIMEOUT);
        let first_outsider_event = answered_within(
            EVENT_WAIT,
            "outsider's first event once its handed clock read the join timeout",
            outsider_topic.next_event(),
        )
        .await
        .or_fail_the_test()
        .unwrap()
        .unwrap();
        outsider_clock.move_forward(NOTHING_MORE_WITHIN);
        let taken_past_the_join_timeout = unexpectedly_found_within(Duration::ZERO, async || {
            Some(outsider_topic.next_event().await)
        })
        .await;

        assert_eq!(first_outsider_event, GossipEvent::JoinTimedOut);
        assert!(
            taken_past_the_join_timeout.is_none(),
            "the outsider took more from the topic once its handed clock read {NOTHING_MORE_WITHIN:?} past its join timeout: {taken_past_the_join_timeout:?}"
        );
        assert!(member_topic.receiver.neighbors().next().is_none());
    }

    #[tokio::test]
    async fn spec_3_7_topic_closed_by_a_gossip_shutdown_ends_with_none() {
        let member = bind_member(FIRST_SEED).await;
        let mut topic = join_topic(&member, Vec::new()).await;
        member.gossip.shutdown().await.unwrap();

        let ended = answered_within(
            EVENT_WAIT,
            "the end of the topic's events",
            topic.next_event(),
        )
        .await
        .or_fail_the_test();

        assert!(ended.is_none());
    }

    #[tokio::test]
    async fn spec_3_7_node_that_falls_behind_the_topic_gets_a_lagged_error_not_a_silent_end() {
        let JoinedPair {
            mut first_topic,
            second_topic,
            first,
            ..
        } = joined_pair().await;
        presence_flood_below(EVENTS_PAST_THE_SUBSCRIPTION_CAPACITY, async |seq| {
            second_topic
                .broadcast(
                    &secret_key(SECOND_SEED),
                    presence_of(SECOND_SEED, "bob", seq),
                )
                .await
                .unwrap();
        })
        .await;
        flood_received_by(&first.gossip).await;

        let first_error = answered_within(LAG_WAIT, "the lagged error of the first topic", async {
            loop {
                if let Err(error) = first_topic.next_event().await.unwrap() {
                    return error;
                }
            }
        })
        .await
        .or_fail_the_test();

        assert!(matches!(first_error, GossipError::Lagged));
    }

    #[tokio::test]
    async fn spec_3_7_two_nodes_exchange_a_signed_presence() {
        let JoinedPair {
            mut first_topic,
            second_topic,
            ..
        } = joined_pair().await;

        second_topic
            .broadcast(&secret_key(SECOND_SEED), presence_of(SECOND_SEED, "bob", 7))
            .await
            .unwrap();
        let presence = presence_in(next_payload(&mut first_topic).await);

        assert_eq!(
            presence.card,
            wire::WirePublicKey::from(secret_key(SECOND_SEED).public())
        );
        assert_eq!(presence.handle, "bob");
        assert_eq!(presence.seq, 7);
    }

    /// The seeds of the members that join, leave and come back, more than twice the five neighbors gossip keeps.
    const COMING_AND_GOING_SEEDS: std::ops::Range<u8> = 60..72;
    const COMINGS_AND_GOINGS: usize = 45;
    /// Three groups take turns: one leaves, the one that left before comes back, and the third stays.
    const GROUPS: usize = 3;
    const MEMBERS_OF_A_GROUP: usize = 4;
    /// Two members that dial each other at once make two connections, and may leave one before either sent on it.
    const ONE_IN_USE_AND_ONE_OF_TWO_DIALS_AT_ONCE: usize = 2;
    /// How long after the last coming the connections that comings and goings left are closed.
    const LEFT_CONNECTIONS_CLOSE_WITHIN: Duration = Duration::from_secs(30);

    /// A member that joins, leaves and comes back.
    struct ComingAndGoing {
        member: Member,
        topic: Option<NetworkTopic>,
    }

    impl ComingAndGoing {
        /// A member of the seed that has yet to join.
        async fn bind(seed: u8) -> Self {
            Self {
                member: bind_member(seed).await,
                topic: None,
            }
        }

        /// Asks to join the topic through the member, the clock of the join timeout standing.
        async fn comes(&mut self, through: EndpointId) {
            let clock = StandingClock::standing_now().monotonic();
            self.topic = Some(join_topic_on(&self.member, vec![through], clock).await);
        }

        /// The most gossip connections the member accepted from one remote that are open.
        fn most_held_from_one_remote(&self) -> usize {
            let open_from: Vec<EndpointId> = self
                .member
                .accepted
                .lock()
                .unwrap()
                .iter()
                .filter_map(WeakConnectionHandle::upgrade)
                .filter(|connection| connection.close_reason().is_none())
                .map(|connection| connection.remote_id())
                .collect();
            open_from
                .iter()
                .map(|remote| open_from.iter().filter(|other| *other == remote).count())
                .max()
                .unwrap_or_default()
        }
    }

    #[tokio::test]
    async fn twelve_members_that_come_and_go_hold_at_most_two_gossip_connections_from_a_remote() {
        let mut members = Vec::new();
        for seed in COMING_AND_GOING_SEEDS {
            members.push(ComingAndGoing::bind(seed).await);
        }
        for learner in &members {
            for known in &members {
                teach_address(&learner.member, &known.member);
            }
        }
        let ids: Vec<EndpointId> = members
            .iter()
            .map(|member| member.member.node.endpoint().id())
            .collect();
        for (number, member) in members.iter_mut().enumerate() {
            member.comes(ids[(number + 1) % ids.len()]).await;
        }
        for member in &mut members {
            joined(member.topic.as_mut().unwrap()).await;
        }
        for round in 0..COMINGS_AND_GOINGS {
            let [leaving, coming, staying] = [round, round + GROUPS - 1, round + 1]
                .map(|group| group % GROUPS * MEMBERS_OF_A_GROUP);
            for place in 0..MEMBERS_OF_A_GROUP {
                members[leaving + place].topic = None;
            }
            for place in 0..MEMBERS_OF_A_GROUP {
                let through = ids[staying + (place + round) % MEMBERS_OF_A_GROUP];
                members[coming + place].comes(through).await;
            }
            for place in 0..MEMBERS_OF_A_GROUP {
                joined(members[coming + place].topic.as_mut().unwrap()).await;
            }
        }

        let most_held = || {
            members
                .iter()
                .map(ComingAndGoing::most_held_from_one_remote)
                .max()
        };
        let left_ones_closed = found_within(
            LEFT_CONNECTIONS_CLOSE_WITHIN,
            "at most two gossip connections accepted from a remote",
            async || (most_held() <= Some(ONE_IN_USE_AND_ONE_OF_TWO_DIALS_AT_ONCE)).then_some(()),
        )
        .await;
        assert!(
            left_ones_closed.is_ok(),
            "a member holds {:?} gossip connections it accepted from one remote",
            most_held()
        );
    }
}
