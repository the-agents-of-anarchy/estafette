use estafette::crypto::NetworkKeys;
use estafette::net::direct::{
    AckRefusal, ClientTimeouts, DirectClient, DirectError, DirectHost, DirectServer,
};
use estafette::net::endpoint::{DIRECT_ALPN, NodeEndpoint, StartedRouter};
use estafette::wire::{
    self, Addr, Introduce, IntroduceAck, Message, MessageAck, MessageId, Version,
};
use iroh::{EndpointAddr, RelayUrl, SecretKey};

use crate::driven_runtime::DrivenRuntime;
use crate::gated_endpoint::{bind_gated_endpoint, unrecorded_connections};
use crate::payload_placeholders::UNSET_MAC;

/// The public mapping the card introduces itself with, an empty one.
const EMPTY_PUBLIC: &[u8] = b"{}";

/// A card whose node never joins the network's topic: it holds no gossip at all, serves the direct protocol alone, sends Messages sealed under the network keys and answers every Introduce under its handle.
pub struct OffTopicSender {
    runtime: DrivenRuntime,
    endpoint: NodeEndpoint,
    router: StartedRouter,
    client: DirectClient,
    handle: String,
}

impl OffTopicSender {
    /// Binds under the card key behind the network gate, homed on the relays, and serves the direct protocol alone, answering every Introduce with the handle.
    pub fn start(
        keys: &NetworkKeys,
        relays: impl IntoIterator<Item = RelayUrl>,
        key: SecretKey,
        handle: &str,
    ) -> Self {
        let runtime = DrivenRuntime::start();
        let card = wire::WirePublicKey::from(key.public());
        let connections = unrecorded_connections();
        let endpoint = bind_gated_endpoint(
            runtime.handle(),
            key,
            *keys.gate_key(),
            relays,
            |_closing| {},
            connections.clone(),
            estafette::net::placement::EndpointPlacement::default(),
        );
        let _inside_runtime = runtime.handle().enter();
        let introduced = IntroducedUnderItsHandle::of(card, handle);
        let router = endpoint.endpoint().start_router(|protocols| {
            protocols.accept(
                DIRECT_ALPN,
                DirectServer::new(NetworkKeys::clone(keys), introduced, &endpoint),
            )
        });
        let client = DirectClient::new(
            endpoint.endpoint().clone(),
            NetworkKeys::clone(keys),
            ClientTimeouts::SPEC,
            connections,
        );
        Self {
            runtime,
            endpoint,
            router,
            client,
            handle: handle.to_owned(),
        }
    }

    /// Sends a Message of that id, stamped sent at that time, with that body, from this card to the node at the address over the direct protocol and returns its acknowledgement.
    pub fn send(
        &self,
        to: EndpointAddr,
        id: MessageId,
        sent_at: u64,
        body: &str,
    ) -> Result<MessageAck, DirectError> {
        let recipient = to.id;
        let message = Message {
            v: Version::CURRENT,
            id,
            to: wire::WirePublicKey::from(recipient),
            handle: self.handle.clone(),
            attached: false,
            sent_at,
            body: body.to_owned(),
            mac: UNSET_MAC,
        };
        self.endpoint.replace_address(to);
        self.runtime
            .handle()
            .block_on(self.client.send_transfer(recipient, message))
    }
}

impl Drop for OffTopicSender {
    fn drop(&mut self) {
        drop(
            self.runtime
                .handle()
                .block_on(self.router.shut_down_within_bound()),
        );
    }
}

/// The direct side of a card that receives no Message and introduces itself under its handle.
pub struct IntroducedUnderItsHandle {
    card: wire::WirePublicKey,
    handle: String,
}

impl IntroducedUnderItsHandle {
    /// The direct side of the card, introducing itself under the handle.
    pub fn of(card: wire::WirePublicKey, handle: &str) -> Self {
        Self {
            card,
            handle: handle.to_owned(),
        }
    }
}

impl DirectHost for IntroducedUnderItsHandle {
    fn is_stopping(&self) -> bool {
        false
    }

    fn own_card(&self) -> Option<wire::WirePublicKey> {
        Some(self.card)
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
            handle: Some(self.handle.clone()),
            public: EMPTY_PUBLIC.to_vec(),
            attached: false,
            addr: Addr::from_endpoint_report(Vec::<String>::new(), []),
            mac: UNSET_MAC,
        }
    }
}
