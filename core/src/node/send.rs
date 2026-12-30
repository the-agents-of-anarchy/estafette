use crate::errors::ErrorCode;
use crate::file_to_send::FileToSend;
use crate::net::direct::{AckRefusal, DirectError, DirectHost};
use crate::node::addresses::endpoint_id;
use crate::node::presence::Node;
use crate::payload::ZERO_MAC;
use crate::peers::{Peer, Status};
use crate::stream_items::join_all;
use crate::transfer::Transfer;
use crate::wire::{
    self, MESSAGE_BODY_LIMIT_BYTES, Message, MessageAck, MessageId, Nonce, SentFile, Version,
};

/// What a delivered message reports: its id and whether the recipient's inbox has a client attached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Delivery {
    pub id: MessageId,
    pub attached: bool,
}

/// What a send that was not delivered reports: the code it failed with, and the id of its message when it failed after minting one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Undelivered {
    /// The send failed with the code before any message was minted.
    BeforeMint(ErrorCode),
    /// The send failed with the code once the message of the id was minted.
    AfterMint { code: ErrorCode, id: MessageId },
}

impl Undelivered {
    /// The code the send failed with.
    #[must_use]
    pub const fn code(&self) -> &ErrorCode {
        match self {
            Self::BeforeMint(code) | Self::AfterMint { code, .. } => code,
        }
    }

    /// The id of the message the send minted before it failed, none for a send that failed before minting one.
    #[must_use]
    pub const fn id(&self) -> Option<MessageId> {
        match self {
            Self::BeforeMint(_) => None,
            Self::AfterMint { id, .. } => Some(*id),
        }
    }

    /// The same failure with the code its sender is told in place of the one the send ended with.
    pub(crate) fn told_as(self, told: impl FnOnce(ErrorCode) -> ErrorCode) -> Self {
        match self {
            Self::BeforeMint(code) => Self::BeforeMint(told(code)),
            Self::AfterMint { code, id } => Self::AfterMint {
                code: told(code),
                id,
            },
        }
    }
}

impl From<Undelivered> for ErrorCode {
    fn from(undelivered: Undelivered) -> Self {
        match undelivered {
            Undelivered::BeforeMint(code) | Undelivered::AfterMint { code, .. } => code,
        }
    }
}

/// The outcome of one send of a broadcast, with the handle it was sent to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BroadcastResult {
    pub to: String,
    pub outcome: Result<Delivery, Undelivered>,
}

/// Whom a name to send to stands for.
enum Recipient {
    /// The member listed under the name, by its card.
    Listed(wire::WirePublicKey),
    /// A member that left under the name and is listed no more.
    Left,
    /// A member of the name that nobody could reach until it was listed no more.
    OutOfReach,
}

/// What a send carries to its member.
enum Carried<'send> {
    Text(&'send str),
    File(FileToSend),
}

impl Carried<'_> {
    /// `too_large` when a text is over the limit of a message; a file was judged as it was read.
    const fn refuse_oversized(&self) -> Result<(), ErrorCode> {
        match self {
            Self::Text(body) if body.len() > MESSAGE_BODY_LIMIT_BYTES => Err(ErrorCode::TooLarge),
            Self::Text(_) | Self::File(_) => Ok(()),
        }
    }
}

impl Node {
    /// Sends the body to the one peer whose effective handle is `to`, by the send algorithm of spec 3.10.
    ///
    /// # Errors
    /// `Undelivered` naming why the message was not delivered, one of the codes of spec 3.10, with the message's id once one was minted.
    pub async fn send(&self, to: &str, body: &str) -> Result<Delivery, Undelivered> {
        self.send_carried(to, Carried::Text(body)).await
    }

    /// Sends the file to the one peer whose effective handle is `to`, by the way of a message.
    ///
    /// # Errors
    /// `Undelivered` as for a message, and where the peer could not write the file.
    pub async fn send_file(&self, to: &str, file: FileToSend) -> Result<Delivery, Undelivered> {
        self.send_carried(to, Carried::File(file)).await
    }

    /// Sends what is carried to the one peer whose effective handle is `to`.
    async fn send_carried(&self, to: &str, carried: Carried<'_>) -> Result<Delivery, Undelivered> {
        let recipient = self.recipient_named(to).map_err(Undelivered::BeforeMint)?;
        carried
            .refuse_oversized()
            .map_err(Undelivered::BeforeMint)?;
        let recipient = match recipient {
            Recipient::Listed(card) => card,
            Recipient::Left => return Err(Undelivered::BeforeMint(ErrorCode::MemberLeft)),
            Recipient::OutOfReach => {
                return Err(Undelivered::BeforeMint(ErrorCode::Unreachable));
            }
        };
        let transfer = self.transfer_to(recipient, carried);
        let id = transfer.envelope().id;
        self.deliver(recipient, id, transfer)
            .await
            .map_err(|code| Undelivered::AfterMint { code, id })
    }

    /// Sends the body to each handle concurrently and returns one result per handle, in the order given.
    pub async fn broadcast(&self, to: &[String], body: &str) -> Vec<BroadcastResult> {
        join_all(to.iter().map(|handle| async move {
            BroadcastResult {
                to: handle.clone(),
                outcome: self.send(handle, body).await,
            }
        }))
        .await
    }

    /// Whom the name stands for, or the code of a send to a name that stands for nobody or for several.
    fn recipient_named(&self, to: &str) -> Result<Recipient, ErrorCode> {
        match only_card(&cards_named(&self.peers(), to)) {
            Err(ErrorCode::NameUnknown) => match self.member_met(to).map(|met| met.status) {
                Some(Status::Gone { .. }) => Ok(Recipient::Left),
                Some(Status::Unreachable { .. }) => Ok(Recipient::OutOfReach),
                Some(Status::Online) | None => Err(ErrorCode::NameUnknown),
            },
            listed => listed.map(Recipient::Listed),
        }
    }

    /// The Message or the file that takes what is carried to the recipient under a fresh id stamped with its send time.
    fn transfer_to(&self, to: wire::WirePublicKey, carried: Carried<'_>) -> Transfer {
        let sent_at = self.state.now_ms();
        let id = self.message_id_stamped(sent_at);
        let handle = self.own_handle().as_str().to_owned();
        let attached = self.state.is_attached();
        match carried {
            Carried::Text(body) => Transfer::Message(Message {
                v: Version::CURRENT,
                id,
                to,
                handle,
                attached,
                sent_at,
                body: body.to_owned(),
                mac: ZERO_MAC,
            }),
            Carried::File(file) => {
                let (name, contents) = file.into_name_and_contents();
                Transfer::File(SentFile {
                    v: Version::CURRENT,
                    id,
                    to,
                    handle,
                    attached,
                    sent_at,
                    name: name.into(),
                    contents,
                    mac: ZERO_MAC,
                })
            }
        }
    }

    /// A fresh message id: a UUID version 7 carrying `now_ms`, its other bits drawn from the node's secure random source (spec 3.1).
    fn message_id_stamped(&self, now_ms: u64) -> MessageId {
        let mut draw = Nonce::default();
        (self.fill_random_bytes)(&mut draw);
        let [random @ .., _, _, _, _, _, _] = draw;
        uuid::Builder::from_unix_timestamp_millis(now_ms, &random)
            .into_uuid()
            .into_bytes()
    }

    /// Writes the transfer of the id to the recipient, waits for its ack, and records the contact, but none for a send the stop ended, and has the recipient probed after a failure that this node's own rebind may have brought about.
    async fn deliver(
        &self,
        recipient: wire::WirePublicKey,
        id: MessageId,
        transfer: Transfer,
    ) -> Result<Delivery, ErrorCode> {
        let target = endpoint_id(&recipient).ok_or(ErrorCode::Unreachable)?;
        let own_endpoint = self.client.watched_endpoint();
        let words_taken_at_send = self.state.words_taken();
        match self.client.send_transfer(target, transfer).await {
            Ok(ack) => {
                self.state.contact_succeeded(recipient);
                delivery_of(&ack, id)
            }
            Err(failure) => {
                if !self.client.tells_of(recipient, &own_endpoint) {
                    self.state.probe_after_own_rebind(recipient);
                } else if !self.state.is_unreachable_in_a_stop(&failure) {
                    self.state.contact_failed(recipient, words_taken_at_send);
                }
                Err(failure_error(&failure))
            }
        }
    }
}

/// The delivery an accepting ack reports, or the refusal of any other ack.
fn delivery_of(ack: &MessageAck, id: MessageId) -> Result<Delivery, ErrorCode> {
    if ack.accepted {
        Ok(Delivery {
            id,
            attached: ack.attached,
        })
    } else {
        Err(refusal_error(ack.reason.as_deref()))
    }
}

/// The cards of the peers whose effective handle is `to`, whatever their status.
fn cards_named(peers: &[Peer], to: &str) -> Vec<wire::WirePublicKey> {
    peers
        .iter()
        .filter(|peer| peer.effective_handle.as_str() == to)
        .map(|peer| peer.card)
        .collect()
}

/// The one card of the matches, or `name_unknown` for none and `name_ambiguous` for several.
const fn only_card(matches: &[wire::WirePublicKey]) -> Result<wire::WirePublicKey, ErrorCode> {
    match matches {
        [] => Err(ErrorCode::NameUnknown),
        [card] => Ok(*card),
        _several => Err(ErrorCode::NameAmbiguous),
    }
}

/// The error code a recipient's refusal reason names, `refused` when it names none that the recipient writes.
fn refusal_error(reason: Option<&str>) -> ErrorCode {
    match AckRefusal::of(reason) {
        Some(AckRefusal::TooLarge) => ErrorCode::TooLarge,
        Some(AckRefusal::NotWritten) => ErrorCode::FileNotWritten,
        Some(AckRefusal::Refused) | None => ErrorCode::Refused,
    }
}

/// The error code of a send that got no valid acknowledgement.
const fn failure_error(failure: &DirectError) -> ErrorCode {
    match failure {
        DirectError::Unreachable => ErrorCode::Unreachable,
        DirectError::AnswerLost => ErrorCode::AnswerLost,
        DirectError::Timeout => ErrorCode::Timeout,
        DirectError::Refused | DirectError::UnsealableRequest(_) => ErrorCode::Refused,
        DirectError::InvalidAck(_)
        | DirectError::OversizedAck
        | DirectError::UnexpectedAck
        | DirectError::MessageAckIdMismatch
        | DirectError::ProbeNonceMismatch => ErrorCode::AnswerUnreadable,
    }
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use iroh::endpoint::Connection;
    use iroh::protocol::{AcceptError, ProtocolHandler};

    use tokio::task::JoinHandle;

    use crate::clock::{MonotonicTime, later_by};
    use crate::crypto::CryptoError;
    use crate::errors::CardsKeptAway;
    use crate::errors::tests::doctor_of_the_default_cards;
    use crate::event::test_fixtures::ENCODE_FAILURE_ONE_BYTE_PAST_THE_WIRE_LIMIT;
    use crate::net::direct::tests::{SPEC_CONNECT_TIMEOUT, closed_within_the_documented_latency};
    use crate::net::direct::{ClientTimeouts, DirectClient, DirectServer};
    use crate::net::endpoint::{BoundEndpoint, DIRECT_ALPN, NodeEndpoint, StartedRouter};
    use crate::node::direct_requests::{DirectContact, DirectOutcome};
    use crate::node::presence::tests::{
        DUPLICATE_KEY_PUBLIC, DialingASilentPeer, FIRST_HANDLE, FIRST_PUBLIC, FIRST_SEED,
        INTEGER_PAST_64_BITS_PUBLIC, INTRODUCE_ROUND_TRIP, LOOKUP_REPLACED, MARKER_HANDLE,
        MARKER_SEED, Member, MemberPlan, NEIGHBOR_UP, PAYLOAD_WAIT, PEER, ReplacedByAStranger,
        SECOND_HANDLE, SECOND_PUBLIC, SECOND_SEED, SPEC_OBSERVER_WAIT, Scratch, THIRD_HANDLE,
        THIRD_SEED, WITNESS_HANDLE, WITNESS_SEED, Witness, attached_client, bind, card,
        client_asking_for_every_frame, direct_answer_after, inbox_frames, keys, listed_within,
        lookup_entry, message_to, settable_clock, settled_direct_answers, short_peer_id,
        start_members, start_members_reaching, start_pair, start_third_through_second,
        start_witnessed, status_within,
    };
    use crate::payload::{OpenError, ZERO_SIGNATURE, open_request, seal_response};
    use crate::peers::Status;
    use crate::refused_join::{NameInUse, NoMember, RefusedJoin};
    use crate::session_keys::KeySource;
    use crate::test_waits::{
        OrFailTheTest, PROBE_NONCE, answered_at_once, answered_within, found_within,
        next_recorded_meeting, record_dropping_every_event, recorded_events, wall_clock_ms,
    };
    use crate::wire::{
        Addr, Departure, Introduce, IntroduceAck, Payload, ProbeAck, Request, Response,
        WIRE_LIMIT_BYTES, message_id_text,
    };

    use super::*;

    const BODY: &str = "a body sent by the send tool";
    const NO_ONE: &str = "nobody";
    const AN_HOUR_AWAY_MS: u64 = 3_600_000;
    /// The longest a member takes to miss a neighbor whose endpoint has closed and to run out a probe of it.
    const GONE_NEIGHBOR_UNREACHABLE_WITHIN: Duration = Duration::from_secs(8);
    const FIRST_CONNECTION_WAIT: Duration = Duration::from_secs(3);
    const FIRST_MATCH_SEED: u8 = 11;
    const MOST_MATCHES: usize = 8;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum PeerPhase {
        Serving,
        Stopping,
    }

    /// What the first member shows once it has applied the answer to the Introduce its peer's Message called for.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum IntroduceApplied {
        LookupRefreshed,
        PeerSetUnreachable,
        ChangedNothing,
    }

    /// What the first member is awaited to show after the Introduce, the answers it had settled before the Introduce being those an answer beyond them is told from.
    enum AwaitedAfterTheIntroduce {
        LookupRefreshed,
        PeerSetUnreachable,
        AnswerBeyond { settled_answers: usize },
    }

    impl PeerPhase {
        /// What a member shows once it has applied the answer of a peer in this phase to its Introduce: a serving peer's refreshes the lookup, a stopping one's refusal sets the peer unreachable.
        fn introduce_applied(self) -> IntroduceApplied {
            match self {
                Self::Serving => IntroduceApplied::LookupRefreshed,
                Self::Stopping => IntroduceApplied::PeerSetUnreachable,
            }
        }
    }

    struct ScriptedHost {
        own_card: wire::WirePublicKey,
        addr: Addr,
        phase: PeerPhase,
        introduced_as: Option<&'static str>,
        public: &'static [u8],
    }

    impl ScriptedHost {
        /// The host answering an Introduce with the address instead of its own.
        fn carrying_the_address(self, addr: Addr) -> Self {
            Self { addr, ..self }
        }
    }

    impl DirectHost for ScriptedHost {
        fn is_stopping(&self) -> bool {
            self.phase == PeerPhase::Stopping
        }

        fn own_card(&self) -> Option<wire::WirePublicKey> {
            Some(self.own_card)
        }

        fn is_attached(&self) -> bool {
            false
        }

        fn receive_message(&self, _sender: wire::WirePublicKey, _message: Message) -> bool {
            false
        }

        fn receive_file(
            &self,
            _sender: wire::WirePublicKey,
            _file: wire::SentFile,
        ) -> impl Future<Output = Result<bool, AckRefusal>> + Send {
            std::future::ready(Err(AckRefusal::Refused))
        }

        fn has_arrived(&self, _sender: wire::WirePublicKey, _transfer: wire::MessageId) -> bool {
            false
        }

        fn receive_introduce(
            &self,
            _sender: wire::WirePublicKey,
            _introduce: Introduce,
        ) -> IntroduceAck {
            IntroduceAck {
                v: Version::CURRENT,
                handle: self.introduced_as.map(str::to_owned),
                public: self.public.to_vec(),
                attached: false,
                addr: self.addr.clone(),
                mac: ZERO_MAC,
            }
        }
    }

    #[derive(Debug)]
    struct CountedConnections<H> {
        server: H,
        connections: Arc<AtomicUsize>,
    }

    impl<H: ProtocolHandler> ProtocolHandler for CountedConnections<H> {
        async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
            self.connections.fetch_add(1, Ordering::SeqCst);
            self.server.accept(connection).await
        }
    }

    struct ScriptedPeer {
        endpoint: BoundEndpoint,
        connections: Arc<AtomicUsize>,
        _router: StartedRouter,
    }

    impl ScriptedPeer {
        async fn connections_after_first(&self) -> usize {
            found_within(
                FIRST_CONNECTION_WAIT,
                "connection accepted by the scripted peer",
                async || {
                    let connections = self.connections.load(Ordering::SeqCst);
                    (connections > 0).then_some(connections)
                },
            )
            .await
            .or_fail_the_test()
        }
    }

    async fn first_member_listing_a_scripted_peer(
        scratch: &Scratch,
        phase: PeerPhase,
    ) -> (Member, ScriptedPeer) {
        first_member_listing_a_peer_served_by(
            scratch,
            |addr, endpoint| {
                DirectServer::new(
                    keys(),
                    ScriptedHost {
                        own_card: card(WITNESS_SEED),
                        addr,
                        phase,
                        introduced_as: None,
                        public: &[],
                    },
                    endpoint,
                )
            },
            phase.introduce_applied(),
        )
        .await
    }

    /// The first member, listing the peer after the peer's Message, once it shows what the applied answer to the Introduce that Message called for leaves.
    async fn first_member_listing_a_peer_served_by<H: ProtocolHandler>(
        scratch: &Scratch,
        server_at: impl FnOnce(Addr, &NodeEndpoint) -> H,
        introduce_applied: IntroduceApplied,
    ) -> (Member, ScriptedPeer) {
        let endpoint = bind(WITNESS_SEED).await;
        let peer_address = endpoint.endpoint().addr();
        let (record, mut recorded) = recorded_events();
        let mut members = start_members_reaching(
            scratch,
            vec![
                MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                    .reaching(&[WITNESS_SEED])
                    .with_report(record),
            ],
            &[(WITNESS_SEED, peer_address)],
        )
        .await;
        let member = members.pop().unwrap();
        endpoint.replace_address(member.endpoint.addr());
        let connections = Arc::new(AtomicUsize::new(0));
        let router = endpoint.endpoint().start_router(|protocols| {
            protocols.accept(
                DIRECT_ALPN,
                CountedConnections {
                    server: server_at(endpoint.endpoint().wire_addr(), &endpoint),
                    connections: Arc::clone(&connections),
                },
            )
        });
        let introducing = DirectClient::new(
            endpoint.endpoint().clone(),
            keys(),
            ClientTimeouts::SPEC,
            crate::net::direct::tests::unrecorded_register(),
        );
        let introduction = message_to(FIRST_SEED, WITNESS_HANDLE);
        let awaited_after_the_introduce = match introduce_applied {
            IntroduceApplied::LookupRefreshed => AwaitedAfterTheIntroduce::LookupRefreshed,
            IntroduceApplied::PeerSetUnreachable => AwaitedAfterTheIntroduce::PeerSetUnreachable,
            IntroduceApplied::ChangedNothing => AwaitedAfterTheIntroduce::AnswerBeyond {
                settled_answers: settled_direct_answers(
                    &member,
                    WITNESS_SEED,
                    DirectContact::Introduce,
                )
                .await,
            },
        };
        assert!(
            introducing
                .send_transfer(member.endpoint.id(), introduction)
                .await
                .unwrap()
                .accepted
        );
        let peer = ScriptedPeer {
            endpoint: endpoint.endpoint().clone(),
            connections,
            _router: router,
        };
        peer.connections_after_first().await;
        match awaited_after_the_introduce {
            AwaitedAfterTheIntroduce::LookupRefreshed => {
                next_recorded_meeting(
                    &mut recorded,
                    LOOKUP_REPLACED,
                    |fields| fields.contains(&(PEER, short_peer_id(WITNESS_SEED))),
                    INTRODUCE_ROUND_TRIP,
                )
                .await
                .or_fail_the_test();
            }
            AwaitedAfterTheIntroduce::PeerSetUnreachable => {
                status_within(
                    &member,
                    WITNESS_SEED,
                    "peer set unreachable by the refused Introduce its Message called for",
                    |status| matches!(status, Status::Unreachable { .. }),
                    INTRODUCE_ROUND_TRIP,
                )
                .await
                .or_fail_the_test();
            }
            AwaitedAfterTheIntroduce::AnswerBeyond { settled_answers } => {
                direct_answer_after(
                    &member,
                    WITNESS_SEED,
                    DirectContact::Introduce,
                    settled_answers,
                    DirectOutcome::Acknowledged,
                    INTRODUCE_ROUND_TRIP,
                )
                .await;
                assert!(
                    std::iter::from_fn(|| recorded.try_recv().ok())
                        .all(|(name, _fields)| name != NEIGHBOR_UP),
                    "the member recorded a gossip neighbor before the answer waited for"
                );
            }
        }
        (member, peer)
    }

    #[tokio::test]
    async fn spec_3_10_send_to_a_listed_handle_delivers_it_and_reports_the_ack() {
        let scratch = Scratch::new("send-delivered").await;
        let (first, second) = start_pair(&scratch).await;
        listed_within(&first, SECOND_SEED, SPEC_OBSERVER_WAIT)
            .await
            .or_fail_the_test();

        let delivery = first.node.send(SECOND_HANDLE, BODY).await.unwrap();

        assert!(!delivery.attached);
        let frame = inbox_frames(&second, 1).await.remove(0);
        assert_eq!(frame["from"], FIRST_HANDLE);
        assert_eq!(frame["body"], BODY);
        assert_eq!(frame["id"], message_id_text(delivery.id));
        drop(scratch);
    }

    const SPEC_UUID_VERSION: usize = 7;
    const UUID_TIMESTAMP_BYTES: usize = 6;
    const BYTES_OF_A_MILLISECOND_COUNT: usize = 8;

    fn unix_millis_stamped_in(id: &uuid::Uuid) -> u64 {
        let mut millis = [0; BYTES_OF_A_MILLISECOND_COUNT];
        millis[BYTES_OF_A_MILLISECOND_COUNT - UUID_TIMESTAMP_BYTES..]
            .copy_from_slice(&id.as_bytes()[..UUID_TIMESTAMP_BYTES]);
        u64::from_be_bytes(millis)
    }

    #[tokio::test]
    async fn spec_3_1_the_id_the_recipient_stores_is_a_uuid_version_7_stamped_by_the_senders_clock()
    {
        let scratch = Scratch::new("send-uuid-v7").await;
        let (first, second) = start_pair(&scratch).await;
        listed_within(&first, SECOND_SEED, SPEC_OBSERVER_WAIT)
            .await
            .or_fail_the_test();

        let sent_from = wall_clock_ms();
        let delivery = first.node.send(SECOND_HANDLE, BODY).await.unwrap();
        let sent_until = wall_clock_ms();

        let frame = inbox_frames(&second, 1).await.remove(0);
        assert_eq!(frame["id"], message_id_text(delivery.id));
        let stored = uuid::Uuid::parse_str(frame["id"].as_str().unwrap()).unwrap();
        assert_eq!(stored.get_version_num(), SPEC_UUID_VERSION);
        assert_eq!(stored.get_variant(), uuid::Variant::RFC4122);
        let stamped = unix_millis_stamped_in(&stored);
        assert!(
            (sent_from..=sent_until).contains(&stamped),
            "stamped {stamped}, sent between {sent_from} and {sent_until}"
        );
        let [drawn_by_the_node @ .., _, _, _, _, _, _] = PROBE_NONCE;
        assert_eq!(
            stored,
            uuid::Builder::from_unix_timestamp_millis(stamped, &drawn_by_the_node).into_uuid()
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_10_send_reports_attached_true_when_the_recipient_has_an_inbox_client() {
        let scratch = Scratch::new("send-attached").await;
        let (first, second) = start_pair(&scratch).await;
        listed_within(&first, SECOND_SEED, SPEC_OBSERVER_WAIT)
            .await
            .or_fail_the_test();
        let inbox_client = attached_client(&second).await;

        let delivery = first.node.send(SECOND_HANDLE, BODY).await.unwrap();

        assert!(delivery.attached);
        drop(inbox_client);
        drop(scratch);
    }

    const CLIENT_GONE_WITHIN: Duration = Duration::from_secs(5);

    /// An inbox record that drops the one inbox client when a frame is delivered and holds the delivery until the socket counts that client gone, keeping what it saw.
    struct DetachingOnDelivery {
        client: std::sync::Mutex<Option<tokio::net::UnixStream>>,
        connected: tokio::sync::watch::Sender<bool>,
        gone: std::sync::atomic::AtomicBool,
        attached_recorded: std::sync::Mutex<Option<serde_json::Value>>,
    }

    const CLIENT_CONNECTED: &str = "inbox.client_connected";
    const CLIENT_GONE: &str = "inbox.client_gone";
    const FRAME_DELIVERED: &str = "inbox.frame_delivered";
    const ATTACHED_FIELD: &str = "attached";

    impl DetachingOnDelivery {
        /// Takes one inbox event: notes a client connected or gone, and on a delivered frame keeps its attached field, drops the client and waits until it is counted gone.
        fn take(&self, event: crate::event::InboxEvent) {
            let event = crate::event::Event::from(event);
            match event.name() {
                CLIENT_CONNECTED => {
                    self.connected.send_replace(true);
                }
                CLIENT_GONE => self.gone.store(true, Ordering::SeqCst),
                FRAME_DELIVERED => {
                    *self.attached_recorded.lock().unwrap() = event
                        .fields()
                        .into_iter()
                        .find_map(|(field, value)| (field == ATTACHED_FIELD).then_some(value));
                    drop(self.client.lock().unwrap().take());
                    self.wait_until_the_client_is_gone();
                }
                _other => {}
            }
        }

        /// Returns once the socket counted the dropped client gone, failing when it does not within the bound.
        fn wait_until_the_client_is_gone(&self) {
            let started = std::time::Instant::now();
            while !self.gone.load(Ordering::SeqCst) {
                assert!(
                    started.elapsed() < CLIENT_GONE_WITHIN,
                    "the inbox client was not counted gone within {CLIENT_GONE_WITHIN:?}"
                );
                std::thread::yield_now();
            }
        }
    }

    #[tokio::test]
    async fn observability_decision_9_a_message_ack_carries_the_attached_state_its_delivery_recorded_though_the_client_left_before_the_ack()
     {
        let scratch = Scratch::new("send-attached-once").await;
        let detaching = Arc::new(DetachingOnDelivery {
            client: std::sync::Mutex::new(None),
            connected: tokio::sync::watch::Sender::new(false),
            gone: std::sync::atomic::AtomicBool::new(false),
            attached_recorded: std::sync::Mutex::new(None),
        });
        let (inbox, _inbox_served_until_dropped) = {
            let detaching = Arc::clone(&detaching);
            scratch.inbox_served_apart(SECOND_SEED, move |event| detaching.take(event))
        };
        let mut members = start_members(
            &scratch,
            vec![
                MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC).with_hosts(&[SECOND_SEED]),
                MemberPlan::new(SECOND_SEED, SECOND_HANDLE, SECOND_PUBLIC)
                    .with_hosts(&[FIRST_SEED])
                    .with_inbox(inbox),
            ],
        )
        .await;
        let second = members.pop().unwrap();
        let first = members.pop().unwrap();
        listed_within(&first, SECOND_SEED, SPEC_OBSERVER_WAIT)
            .await
            .or_fail_the_test();
        let mut connected = detaching.connected.subscribe();
        let client = client_asking_for_every_frame(&second.inbox_path).await;
        *detaching.client.lock().unwrap() = Some(client);
        tokio::time::timeout(
            CLIENT_GONE_WITHIN,
            connected.wait_for(|connected| *connected),
        )
        .await
        .unwrap()
        .unwrap();

        let delivery = first.node.send(SECOND_HANDLE, BODY).await.unwrap();

        assert!(detaching.gone.load(Ordering::SeqCst));
        assert_eq!(
            *detaching.attached_recorded.lock().unwrap(),
            Some(serde_json::Value::from(true))
        );
        assert!(delivery.attached);
        drop(scratch);
    }

    /// Spec 3.16: a send is never refused for the recorded status of its peer, so a peer recorded gone by a Departure whose process answers still gets the message and acknowledges it.
    #[tokio::test]
    async fn spec_3_16_a_send_to_a_peer_recorded_gone_whose_process_is_alive_is_delivered_and_acknowledged()
     {
        let scratch = Scratch::new("send-gone-alive").await;
        let (first, second) = start_pair(&scratch).await;
        listed_within(&first, SECOND_SEED, SPEC_OBSERVER_WAIT)
            .await
            .or_fail_the_test();
        let witness = Witness::joined_through(WITNESS_SEED, None, &first.endpoint).await;
        witness
            .broadcast_as(
                SECOND_SEED,
                Payload::Departure(Departure {
                    v: Version::CURRENT,
                    card: card(SECOND_SEED),
                    seq: wall_clock_ms(),
                    mac: ZERO_MAC,
                    sig: ZERO_SIGNATURE,
                }),
            )
            .await;
        status_within(
            &first,
            SECOND_SEED,
            "second member listed as gone by the first",
            |status| matches!(status, Status::Gone { .. }),
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();

        let delivery = first.node.send(SECOND_HANDLE, BODY).await.unwrap();

        let frame = inbox_frames(&second, 1).await.remove(0);
        assert_eq!(frame["id"], message_id_text(delivery.id));
        assert_eq!(frame["body"], BODY);
        drop(scratch);
    }

    #[tokio::test]
    async fn a_dead_member_6_a_send_to_one_that_nobody_could_reach_for_an_hour_is_unreachable_without_a_dial()
     {
        let scratch = Scratch::new("send-out-of-reach").await;
        let (reads_the_wall_clock, reading) = settable_clock(wall_clock_ms());
        let (first, witness) = start_witnessed(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .with_clock(reads_the_wall_clock),
            Some(WITNESS_HANDLE),
        )
        .await;
        listed_within(&first, WITNESS_SEED, SPEC_OBSERVER_WAIT)
            .await
            .or_fail_the_test();
        witness.close().await;
        status_within(
            &first,
            WITNESS_SEED,
            "witness that is gone listed as unreachable",
            |status| matches!(status, Status::Unreachable { .. }),
            GONE_NEIGHBOR_UNREACHABLE_WITHIN,
        )
        .await
        .or_fail_the_test();

        reading.fetch_add(AN_HOUR_AWAY_MS, std::sync::atomic::Ordering::SeqCst);
        let sent = first.node.send(WITNESS_HANDLE, BODY).await;

        assert_eq!(first.node.peers(), Vec::<Peer>::new());
        assert_eq!(first.node.members_away().len(), 1);
        assert!(
            matches!(sent, Err(Undelivered::BeforeMint(ErrorCode::Unreachable))),
            "{sent:?}"
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn a_file_goes_to_a_member_point_4_a_file_to_one_that_left_over_an_hour_ago_is_refused_as_to_one_that_left()
     {
        let scratch = Scratch::new("file-long-gone").await;
        let (reads_the_wall_clock, reading) = settable_clock(wall_clock_ms());
        let (first, witness) = start_witnessed(
            &scratch,
            MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC)
                .with_clock(reads_the_wall_clock),
            Some(WITNESS_HANDLE),
        )
        .await;
        listed_within(&first, WITNESS_SEED, SPEC_OBSERVER_WAIT)
            .await
            .or_fail_the_test();
        witness
            .broadcast_as(
                WITNESS_SEED,
                Payload::Departure(Departure {
                    v: Version::CURRENT,
                    card: card(WITNESS_SEED),
                    seq: wall_clock_ms(),
                    mac: ZERO_MAC,
                    sig: ZERO_SIGNATURE,
                }),
            )
            .await;
        status_within(
            &first,
            WITNESS_SEED,
            "witness that left listed as gone",
            |status| matches!(status, Status::Gone { .. }),
            PAYLOAD_WAIT,
        )
        .await
        .or_fail_the_test();
        let standing = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let file = FileToSend::at(standing).unwrap();

        reading.fetch_add(AN_HOUR_AWAY_MS, std::sync::atomic::Ordering::SeqCst);
        let sent = first.node.send_file(WITNESS_HANDLE, file).await;

        assert_eq!(first.node.peers(), Vec::<Peer>::new());
        assert!(
            matches!(sent, Err(Undelivered::BeforeMint(ErrorCode::MemberLeft))),
            "{sent:?}"
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_10_send_to_a_name_no_member_has_is_name_unknown() {
        let scratch = Scratch::new("send-unknown").await;
        let (first, _second) = start_pair(&scratch).await;
        listed_within(&first, SECOND_SEED, SPEC_OBSERVER_WAIT)
            .await
            .or_fail_the_test();

        let refused = first.node.send(NO_ONE, BODY).await;

        assert_eq!(
            refused.map_err(ErrorCode::from),
            Err(ErrorCode::NameUnknown)
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_10_send_of_a_body_over_the_limit_is_too_large_before_any_connection() {
        let scratch = Scratch::new("send-too-large").await;
        let (first, second) = start_pair(&scratch).await;
        listed_within(&first, SECOND_SEED, SPEC_OBSERVER_WAIT)
            .await
            .or_fail_the_test();
        closed_within_the_documented_latency(second.endpoint.close()).await;
        let oversized = "x".repeat(MESSAGE_BODY_LIMIT_BYTES + 1);

        let refused = first.node.send(SECOND_HANDLE, &oversized).await;

        assert_eq!(refused.map_err(ErrorCode::from), Err(ErrorCode::TooLarge));
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_10_send_of_a_body_at_the_limit_is_delivered() {
        let scratch = Scratch::new("send-at-limit").await;
        let (first, second) = start_pair(&scratch).await;
        listed_within(&first, SECOND_SEED, SPEC_OBSERVER_WAIT)
            .await
            .or_fail_the_test();
        let at_limit = "x".repeat(MESSAGE_BODY_LIMIT_BYTES);

        let delivery = first.node.send(SECOND_HANDLE, &at_limit).await;

        delivery.unwrap();
        let frame = inbox_frames(&second, 1).await.remove(0);
        assert_eq!(
            frame["body"].as_str().map(str::len),
            Some(MESSAGE_BODY_LIMIT_BYTES)
        );
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_10_send_to_a_peer_that_cannot_be_connected_is_unreachable_and_sets_it_unreachable()
     {
        let scratch = Scratch::new("send-unreachable").await;
        let (first, peer) =
            first_member_listing_a_scripted_peer(&scratch, PeerPhase::Serving).await;
        closed_within_the_documented_latency(peer.endpoint.close()).await;

        let failed = first.node.send(WITNESS_HANDLE, BODY).await;

        assert_eq!(failed.map_err(ErrorCode::from), Err(ErrorCode::Unreachable));
        let status = listed_within(&first, WITNESS_SEED, Duration::ZERO)
            .await
            .or_fail_the_test()
            .status;
        assert!(matches!(status, Status::Unreachable { .. }), "{status:?}");
        drop(scratch);
    }

    /// How much later the second of two sends to a silent member is called than the first.
    const CALLED_LATER_BY: Duration = Duration::from_secs(3);
    /// The longest an answer takes once the clock reads the instant it is due.
    const ANSWERED_ONCE_DUE_WITHIN: Duration = Duration::from_secs(1);

    /// Calls a send to the silent member, which has to wait, and leaves it to a task of its own.
    async fn sending_to_the_silent_peer(
        node: &Arc<Node>,
    ) -> JoinHandle<Result<Delivery, Undelivered>> {
        let sender = Arc::clone(node);
        let mut sending = Box::pin(async move { sender.send(MARKER_HANDLE, BODY).await });
        assert!(answered_at_once(&mut sending).await.is_none());
        tokio::spawn(sending)
    }

    #[tokio::test]
    async fn spec_3_14_a_send_is_unreachable_at_its_connect_timeout_though_a_later_send_still_dials_the_member()
     {
        let scratch = Scratch::new("send-two-silent").await;
        let DialingASilentPeer {
            member,
            witness: _witness,
            clock,
            ..
        } = DialingASilentPeer::started(&scratch, record_dropping_every_event())
            .await
            .past_its_introduce()
            .await;
        let node = Arc::new(member.node);
        let first = sending_to_the_silent_peer(&node).await;
        clock.move_forward(CALLED_LATER_BY);
        let second = sending_to_the_silent_peer(&node).await;

        clock.move_forward(SPEC_CONNECT_TIMEOUT.saturating_sub(CALLED_LATER_BY));
        let first = answered_within(ANSWERED_ONCE_DUE_WITHIN, "answer of the first send", first)
            .await
            .or_fail_the_test()
            .unwrap();
        let second_ended_with_the_first = second.is_finished();
        clock.move_forward(CALLED_LATER_BY);
        let second = answered_within(
            ANSWERED_ONCE_DUE_WITHIN,
            "answer of the second send",
            second,
        )
        .await
        .or_fail_the_test()
        .unwrap();

        assert_eq!(first.map_err(ErrorCode::from), Err(ErrorCode::Unreachable));
        assert!(!second_ended_with_the_first);
        assert_eq!(second.map_err(ErrorCode::from), Err(ErrorCode::Unreachable));
        drop(scratch);
    }

    #[tokio::test]
    async fn a_send_that_runs_out_after_a_presence_of_its_receiver_was_taken_leaves_it_listed_online_spec_3_8()
     {
        let scratch = Scratch::new("send-overtaken").await;
        let dialing = DialingASilentPeer::started(&scratch, record_dropping_every_event())
            .await
            .past_its_introduce()
            .await;
        let is_listed_online = async || {
            status_within(
                &dialing.member,
                MARKER_SEED,
                "silent card listed online",
                |status| status == Status::Online,
                PAYLOAD_WAIT,
            )
            .await
            .or_fail_the_test();
        };
        let mut sending = Box::pin(dialing.member.node.send(MARKER_HANDLE, BODY));
        assert!(answered_at_once(&mut sending).await.is_none());

        dialing.announce_the_silent_card().await;
        is_listed_online().await;
        dialing.clock.move_forward(SPEC_CONNECT_TIMEOUT);
        let sent = answered_within(ANSWERED_ONCE_DUE_WITHIN, "answer of the send", sending)
            .await
            .or_fail_the_test();

        assert_eq!(sent.map_err(ErrorCode::from), Err(ErrorCode::Unreachable));
        is_listed_online().await;
        drop(scratch);
    }

    /// Calls a send to the second's card and leaves it to a task of its own.
    fn sending_to_the_second(node: &Arc<Node>) -> JoinHandle<Result<Delivery, Undelivered>> {
        let sender = Arc::clone(node);
        tokio::spawn(async move { sender.send(SECOND_HANDLE, BODY).await })
    }

    #[tokio::test]
    async fn spec_3_14_a_send_past_a_stranger_is_unreachable_at_its_connect_timeout_though_a_later_send_still_goes_on_past_it()
     {
        let scratch = Scratch::new("send-two-stranger").await;
        let (member, replaced) =
            ReplacedByAStranger::beside_a_member(&scratch, record_dropping_every_event()).await;
        replaced.end_the_silent_process().await;
        let node = Arc::new(member.node);
        let first_due = later_by(replaced.clock.now(), SPEC_CONNECT_TIMEOUT);
        let first = sending_to_the_second(&node);
        replaced
            .wait_until_the_dial_pauses_after_the_stranger()
            .await;
        replaced.clock.move_forward(CALLED_LATER_BY);
        let later = sending_to_the_second(&node);
        let later_due = later_by(replaced.clock.now(), SPEC_CONNECT_TIMEOUT);
        replaced
            .clock
            .asked_to_wake("the connect timeout of the later send", later_due)
            .await;

        replaced
            .clock
            .move_forward(first_due.saturating_duration_since(replaced.clock.now()));
        let first = answered_within(ANSWERED_ONCE_DUE_WITHIN, "answer of the first send", first)
            .await
            .or_fail_the_test()
            .unwrap();
        replaced
            .wait_until_the_dial_pauses_after_the_stranger()
            .await;
        let later_ended_early = later.is_finished();
        replaced
            .clock
            .move_forward(later_due.saturating_duration_since(replaced.clock.now()));
        let later = answered_within(ANSWERED_ONCE_DUE_WITHIN, "answer of the later send", later)
            .await
            .or_fail_the_test()
            .unwrap();

        assert_eq!(first.map_err(ErrorCode::from), Err(ErrorCode::Unreachable));
        assert!(!later_ended_early);
        assert_eq!(later.map_err(ErrorCode::from), Err(ErrorCode::Unreachable));
        drop(scratch);
    }

    #[tokio::test]
    async fn spec_3_10_a_refused_send_returns_refused_and_drops_the_held_connection() {
        let scratch = Scratch::new("send-refused").await;
        let (first, peer) =
            first_member_listing_a_scripted_peer(&scratch, PeerPhase::Stopping).await;

        let refused = first.node.send(WITNESS_HANDLE, BODY).await;
        let connections_after_refusal = peer.connections.load(Ordering::SeqCst);
        let refused_again = first.node.send(WITNESS_HANDLE, BODY).await;

        assert_eq!(refused.map_err(ErrorCode::from), Err(ErrorCode::Refused));
        assert_eq!(
            refused_again.map_err(ErrorCode::from),
            Err(ErrorCode::Refused)
        );
        assert_eq!(
            peer.connections.load(Ordering::SeqCst),
            connections_after_refusal + 1
        );
        drop(scratch);
    }

    const ANOTHER_MESSAGE_ID: MessageId = [8; 16];

    #[derive(Debug)]
    struct AckingAnotherMessageId {
        addr: Addr,
    }

    impl AckingAnotherMessageId {
        fn answer(&self, request: Request) -> Response {
            match request {
                Request::Message(_) | Request::File(_) => Response::MessageAck(MessageAck {
                    v: Version::CURRENT,
                    id: ANOTHER_MESSAGE_ID,
                    accepted: true,
                    attached: true,
                    reason: None,
                }),
                Request::Probe(probe) => Response::ProbeAck(ProbeAck {
                    v: Version::CURRENT,
                    nonce: probe.nonce,
                    attached: false,
                    mac: ZERO_MAC,
                }),
                Request::Introduce(_) => Response::IntroduceAck(IntroduceAck {
                    v: Version::CURRENT,
                    handle: None,
                    public: Vec::new(),
                    attached: false,
                    addr: self.addr.clone(),
                    mac: ZERO_MAC,
                }),
            }
        }
    }

    impl ProtocolHandler for AckingAnotherMessageId {
        async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
            while let Ok((mut send, mut recv)) = connection.accept_bi().await {
                let request_bytes = recv.read_to_end(WIRE_LIMIT_BYTES).await.unwrap();
                let request = open_request(&keys(), &request_bytes).unwrap();
                let response = seal_response(&keys(), self.answer(request)).unwrap();
                send.write_all(&response).await.unwrap();
                send.finish().unwrap();
            }
            Ok(())
        }
    }

    #[tokio::test]
    async fn spec_3_10_a_send_acknowledged_for_another_id_fails_sets_the_peer_unreachable_and_drops_the_held_connection()
     {
        let scratch = Scratch::new("send-ack-id").await;
        let (first, peer) = first_member_listing_a_peer_served_by(
            &scratch,
            |addr, _endpoint| AckingAnotherMessageId { addr },
            IntroduceApplied::LookupRefreshed,
        )
        .await;

        let failed = first.node.send(WITNESS_HANDLE, BODY).await;
        let connections_after_failure = peer.connections.load(Ordering::SeqCst);
        let failed_again = first.node.send(WITNESS_HANDLE, BODY).await;

        assert_eq!(
            failed.map_err(ErrorCode::from),
            Err(ErrorCode::AnswerUnreadable)
        );
        assert_eq!(
            failed_again.map_err(ErrorCode::from),
            Err(ErrorCode::AnswerUnreadable)
        );
        assert_eq!(
            peer.connections.load(Ordering::SeqCst),
            connections_after_failure + 1
        );
        let status = listed_within(&first, WITNESS_SEED, Duration::ZERO)
            .await
            .or_fail_the_test()
            .status;
        assert!(matches!(status, Status::Unreachable { .. }), "{status:?}");
        drop(scratch);
    }

    /// A peer that acknowledges each request, but refuses the first Message it takes, once it is told to.
    #[derive(Debug)]
    struct RefusingItsFirstMessageOnceTold {
        addr: Addr,
        messages_taken: Arc<AtomicUsize>,
        refuse: Arc<tokio::sync::Notify>,
    }

    impl RefusingItsFirstMessageOnceTold {
        async fn answer(&self, request: Request) -> Response {
            let Request::Message(message) = &request else {
                let otherwise = AckingAnotherMessageId {
                    addr: self.addr.clone(),
                };
                return otherwise.answer(request);
            };
            let is_first = self.messages_taken.fetch_add(1, Ordering::SeqCst) == 0;
            if is_first {
                self.refuse.notified().await;
            }
            Response::MessageAck(MessageAck {
                v: Version::CURRENT,
                id: message.id,
                accepted: !is_first,
                attached: true,
                reason: is_first.then(|| ErrorCode::Refused.code().to_owned()),
            })
        }
    }

    impl ProtocolHandler for RefusingItsFirstMessageOnceTold {
        async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
            while let Ok((mut send, mut recv)) = connection.accept_bi().await {
                let request_bytes = recv.read_to_end(WIRE_LIMIT_BYTES).await.unwrap();
                let request = open_request(&keys(), &request_bytes).unwrap();
                let response = seal_response(&keys(), self.answer(request).await).unwrap();
                send.write_all(&response).await.unwrap();
                send.finish().unwrap();
            }
            Ok(())
        }
    }

    #[tokio::test]
    async fn spec_3_10_a_send_refused_on_an_old_connection_leaves_held_the_one_a_later_send_dialed()
    {
        let scratch = Scratch::new("send-old-refused").await;
        let messages_taken = Arc::new(AtomicUsize::new(0));
        let refuse = Arc::new(tokio::sync::Notify::new());
        let (first, peer) = first_member_listing_a_peer_served_by(
            &scratch,
            |addr, _endpoint| RefusingItsFirstMessageOnceTold {
                addr,
                messages_taken: Arc::clone(&messages_taken),
                refuse: Arc::clone(&refuse),
            },
            IntroduceApplied::LookupRefreshed,
        )
        .await;
        let node = Arc::new(first.node);
        let sender = Arc::clone(&node);
        let old = tokio::spawn(async move { sender.send(WITNESS_HANDLE, BODY).await });
        found_within(
            FIRST_CONNECTION_WAIT,
            "first message taken by the peer",
            async || (messages_taken.load(Ordering::SeqCst) == 1).then_some(()),
        )
        .await
        .or_fail_the_test();
        node.client
            .drop_connection_held_or_dialed(peer.endpoint.id())
            .await;
        node.send(WITNESS_HANDLE, BODY).await.unwrap();
        let connections_of_both = peer.connections.load(Ordering::SeqCst);

        refuse.notify_one();
        let refused = answered_within(ANSWERED_ONCE_DUE_WITHIN, "refusal of the old send", old)
            .await
            .or_fail_the_test()
            .unwrap();
        node.send(WITNESS_HANDLE, BODY).await.unwrap();

        assert_eq!(refused.map_err(ErrorCode::from), Err(ErrorCode::Refused));
        assert_eq!(peer.connections.load(Ordering::SeqCst), connections_of_both);
        drop(scratch);
    }

    /// The one direct address that only a refused acknowledgement carries.
    const ADDRESS_ONLY_THE_REFUSED_ACK_CARRIES: SocketAddr =
        SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 7)), 9);

    /// An address holding no relay and the one direct address only a refused acknowledgement carries.
    fn only_the_refused_ack_carries() -> Addr {
        Addr::from_endpoint_report([], [ADDRESS_ONLY_THE_REFUSED_ACK_CARRIES])
    }

    /// The direct addresses the member's lookup holds for the seed's card, failing the test when the lookup holds no entry for it.
    async fn direct_addresses_the_lookup_holds(member: &Member, seed: u8) -> Vec<SocketAddr> {
        lookup_entry(&member.endpoint, seed)
            .await
            .unwrap_or_else(|| panic!("the lookup holds no entry for the card of seed {seed}"))
            .ip_addrs()
            .copied()
            .collect()
    }

    #[tokio::test]
    async fn spec_3_5_an_introduce_ack_whose_public_no_card_sends_changes_nothing_at_the_node() {
        for public in [DUPLICATE_KEY_PUBLIC, INTEGER_PAST_64_BITS_PUBLIC] {
            let scratch = Scratch::new("introduce-ack-public").await;
            let (first, _peer) = first_member_listing_a_peer_served_by(
                &scratch,
                |addr, endpoint| {
                    DirectServer::new(
                        keys(),
                        ScriptedHost {
                            own_card: card(WITNESS_SEED),
                            addr,
                            phase: PeerPhase::Serving,
                            introduced_as: Some(WITNESS_HANDLE),
                            public,
                        }
                        .carrying_the_address(only_the_refused_ack_carries()),
                        endpoint,
                    )
                },
                IntroduceApplied::ChangedNothing,
            )
            .await;

            let listed = listed_within(&first, WITNESS_SEED, Duration::ZERO)
                .await
                .or_fail_the_test();

            assert_eq!(listed.public, None, "{}", String::from_utf8_lossy(public));
            assert!(listed.attached, "{}", String::from_utf8_lossy(public));
            assert!(
                !direct_addresses_the_lookup_holds(&first, WITNESS_SEED)
                    .await
                    .contains(&ADDRESS_ONLY_THE_REFUSED_ACK_CARRIES),
                "{}",
                String::from_utf8_lossy(public)
            );
            drop(scratch);
        }
    }

    #[tokio::test]
    async fn spec_3_8_a_send_answered_by_a_refusal_sets_an_unreachable_peer_online() {
        let scratch = Scratch::new("send-contact").await;
        let (first, _peer) =
            first_member_listing_a_scripted_peer(&scratch, PeerPhase::Stopping).await;
        let before = listed_within(&first, WITNESS_SEED, Duration::ZERO)
            .await
            .or_fail_the_test()
            .status;

        let refused = first.node.send(WITNESS_HANDLE, BODY).await;

        assert!(matches!(before, Status::Unreachable { .. }), "{before:?}");
        assert_eq!(refused.map_err(ErrorCode::from), Err(ErrorCode::Refused));
        let after = listed_within(&first, WITNESS_SEED, Duration::ZERO)
            .await
            .or_fail_the_test()
            .status;
        assert_eq!(after, Status::Online);
        drop(scratch);
    }

    #[tokio::test]
    async fn test_14_broadcast_to_three_names_one_unknown_returns_two_delivered_and_one_name_unknown()
     {
        let scratch = Scratch::new("send-t14").await;
        let (first, second) = start_pair(&scratch).await;
        let third = start_third_through_second(&scratch, &second, THIRD_HANDLE).await;
        listed_within(&first, SECOND_SEED, SPEC_OBSERVER_WAIT)
            .await
            .or_fail_the_test();
        listed_within(&first, THIRD_SEED, SPEC_OBSERVER_WAIT)
            .await
            .or_fail_the_test();
        let handles = [
            THIRD_HANDLE.to_owned(),
            NO_ONE.to_owned(),
            SECOND_HANDLE.to_owned(),
        ];

        let results = first.node.broadcast(&handles, BODY).await;

        assert_eq!(
            results
                .iter()
                .map(|result| result.to.as_str())
                .collect::<Vec<_>>(),
            [THIRD_HANDLE, NO_ONE, SECOND_HANDLE]
        );
        assert_eq!(
            results[1].outcome,
            Err(Undelivered::BeforeMint(ErrorCode::NameUnknown))
        );
        let to_third = inbox_frames(&third, 1).await.remove(0);
        let to_second = inbox_frames(&second, 1).await.remove(0);
        assert_eq!(
            to_third["id"],
            message_id_text(results[0].outcome.as_ref().unwrap().id)
        );
        assert_eq!(
            to_second["id"],
            message_id_text(results[2].outcome.as_ref().unwrap().id)
        );
        assert_eq!(to_third["body"], BODY);
        assert_eq!(to_second["body"], BODY);
        drop(scratch);
    }

    fn cards_seeded_by_index(count: usize) -> Vec<wire::WirePublicKey> {
        (FIRST_MATCH_SEED..=u8::MAX).take(count).map(card).collect()
    }

    #[test]
    fn spec_3_10_several_matches_are_name_ambiguous() {
        for count in 2..=MOST_MATCHES {
            let matches = cards_seeded_by_index(count);

            let decided = only_card(&matches);

            assert_eq!(decided, Err(ErrorCode::NameAmbiguous));
        }
    }

    const fn variant_name(failure: &DirectError) -> &'static str {
        match failure {
            DirectError::Unreachable => "Unreachable",
            DirectError::AnswerLost => "AnswerLost",
            DirectError::Timeout => "Timeout",
            DirectError::Refused => "Refused",
            DirectError::UnsealableRequest(_) => "UnsealableRequest",
            DirectError::InvalidAck(_) => "InvalidAck",
            DirectError::OversizedAck => "OversizedAck",
            DirectError::UnexpectedAck => "UnexpectedAck",
            DirectError::MessageAckIdMismatch => "MessageAckIdMismatch",
            DirectError::ProbeNonceMismatch => "ProbeNonceMismatch",
        }
    }

    #[test]
    fn spec_3_10_a_failed_ack_is_unreachable_or_timeout_only_for_those_failures() {
        let expected = [
            (DirectError::Unreachable, ErrorCode::Unreachable),
            (DirectError::AnswerLost, ErrorCode::AnswerLost),
            (DirectError::Timeout, ErrorCode::Timeout),
            (DirectError::Refused, ErrorCode::Refused),
            (
                DirectError::UnsealableRequest(ENCODE_FAILURE_ONE_BYTE_PAST_THE_WIRE_LIMIT),
                ErrorCode::Refused,
            ),
            (
                DirectError::InvalidAck(OpenError::Crypto(CryptoError::MacMismatch)),
                ErrorCode::AnswerUnreadable,
            ),
            (DirectError::OversizedAck, ErrorCode::AnswerUnreadable),
            (DirectError::UnexpectedAck, ErrorCode::AnswerUnreadable),
            (
                DirectError::MessageAckIdMismatch,
                ErrorCode::AnswerUnreadable,
            ),
            (DirectError::ProbeNonceMismatch, ErrorCode::AnswerUnreadable),
        ];

        for (failure, code) in expected {
            assert_eq!(failure_error(&failure), code, "{}", variant_name(&failure));
        }
    }

    #[test]
    fn spec_3_10_a_refusal_reason_is_too_large_only_when_it_is_the_too_large_code() {
        let other_codes = [
            ErrorCode::NotJoined,
            RefusedJoin::from(NoMember::NameUnknown {
                name: "amy".parse().unwrap(),
                near: Vec::new(),
            })
            .into(),
            RefusedJoin::from(NoMember::CardsOutOfReach {
                name: "amy".parse().unwrap(),
                kept_away: CardsKeptAway {
                    reason: String::new(),
                    in_the_way: None,
                    elsewhere: String::new(),
                },
            })
            .into(),
            RefusedJoin::from(NameInUse::Here(KeySource::NotHanded)).into(),
            RefusedJoin::from(NameInUse::Here(KeySource::Handed)).into(),
            RefusedJoin::from(NameInUse::WithoutAMember {
                name: "amy".parse().unwrap(),
            })
            .into(),
            RefusedJoin::from(NoMember::CardInvalid {
                doctor: doctor_of_the_default_cards("acme"),
            })
            .into(),
            RefusedJoin::from(NoMember::NotMade {
                reason: String::new(),
            })
            .into(),
            RefusedJoin::from(NoMember::SidecarInvalid {
                doctor: doctor_of_the_default_cards("acme"),
            })
            .into(),
            ErrorCode::NameUnknown,
            ErrorCode::NameAmbiguous,
            ErrorCode::Unreachable,
            ErrorCode::AnswerLost,
            ErrorCode::AnswerUnreadable,
            ErrorCode::Timeout,
            ErrorCode::Refused,
            ErrorCode::BadRequest {
                fault: String::new(),
            },
            ErrorCode::AlreadyJoined {
                name: "amy".parse().unwrap(),
            },
            ErrorCode::KeyWasHanded,
        ];
        assert_eq!(refusal_error(Some("too_large")), ErrorCode::TooLarge);
        assert_eq!(
            refusal_error(Some("not_written")),
            ErrorCode::FileNotWritten
        );
        for reason in &other_codes {
            assert_eq!(refusal_error(Some(reason.code())), ErrorCode::Refused);
        }
        assert_eq!(refusal_error(None), ErrorCode::Refused);
    }
}
