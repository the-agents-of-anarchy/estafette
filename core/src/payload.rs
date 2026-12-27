use std::fmt;

use iroh::{PublicKey, RelayUrl, SecretKey, Signature};
use serde_json::{Map, Value};

use crate::card::{PUBLIC_MAX_BYTES, is_card_public};
use crate::config::host_relay_url;
use crate::crypto::{
    CryptoError, MAC_LEN, Mac, NetworkKeys, SignedPayloadKind, sign_payload,
    verify_host_certificate, verify_payload_signature,
};
use crate::wire::{
    self, CodecError, Departure, EncodeError, Infrastructure, IntroduceAck, MessageAck, Payload,
    Presence, PresenceRequest, ProbeAck, Request, Response, SignatureBytes, Unreachable, Wire,
    decode, encode,
};

const GOSSIP_FRAME_BYTES: usize = 4096;
const GOSSIP_LAYER_OVERHEAD_BYTES: usize = 38;
const LARGEST_GOSSIP_PAYLOAD_BYTES: usize = GOSSIP_FRAME_BYTES - GOSSIP_LAYER_OVERHEAD_BYTES;
/// The public fact that tells when a member's session joined, in milliseconds since 1970 by its own clock.
const JOINED_FACT: &str = "joined";
pub(crate) const ZERO_MAC: Mac = Mac::from_bytes([0; MAC_LEN]);
pub(crate) const ZERO_SIGNATURE: SignatureBytes = SignatureBytes([0; Signature::LENGTH]);

/// Why a gossip payload could not be sealed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SealError {
    Encode(EncodeError),
    SignerIsNotThePayloadSigner,
    OverGossipFrame { bytes: usize },
}

impl fmt::Display for SealError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Encode(source) => source.fmt(formatter),
            Self::SignerIsNotThePayloadSigner => formatter
                .write_str("the signing key is not the key the payload names as its signer"),
            Self::OverGossipFrame { bytes } => write!(
                formatter,
                "a payload of {bytes} bytes is past the {LARGEST_GOSSIP_PAYLOAD_BYTES} bytes the gossip frame of {GOSSIP_FRAME_BYTES} bytes leaves after {GOSSIP_LAYER_OVERHEAD_BYTES} bytes of gossip layer overhead"
            ),
        }
    }
}

impl std::error::Error for SealError {}

impl From<EncodeError> for SealError {
    fn from(source: EncodeError) -> Self {
        Self::Encode(source)
    }
}

/// Why a direct request or response could not be opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenError {
    Codec(CodecError),
    Encode(EncodeError),
    Crypto(CryptoError),
}

impl fmt::Display for OpenError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Codec(source) => source.fmt(formatter),
            Self::Encode(source) => source.fmt(formatter),
            Self::Crypto(source) => source.fmt(formatter),
        }
    }
}

impl std::error::Error for OpenError {}

impl From<CodecError> for OpenError {
    fn from(source: CodecError) -> Self {
        Self::Codec(source)
    }
}

impl From<EncodeError> for OpenError {
    fn from(source: EncodeError) -> Self {
        Self::Encode(source)
    }
}

impl From<CryptoError> for OpenError {
    fn from(source: CryptoError) -> Self {
        Self::Crypto(source)
    }
}

macro_rules! on_each_payload_variant {
    ($payload:expr, $inner:ident => $body:expr) => {
        match $payload {
            Payload::Presence($inner) => $body,
            Payload::Departure($inner) => $body,
            Payload::Unreachable($inner) => $body,
            Payload::Infrastructure($inner) => $body,
            Payload::PresenceRequest($inner) => $body,
        }
    };
}

/// The kind and the signer a payload names for itself.
fn signer_of(payload: &Payload) -> (SignedPayloadKind, wire::WirePublicKey) {
    let facts = payload.facts();
    (facts.kind, facts.signer)
}

/// The number a payload is ordered by: the seq of a Presence, Departure or `PresenceRequest`, the ts of an Unreachable or Infrastructure record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PayloadStamp {
    Seq(u64),
    Ts(u64),
}

/// What a gossip payload says of itself, whether or not it verified: its kind, the key it names as its signer, and its stamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PayloadFacts {
    pub kind: SignedPayloadKind,
    pub signer: wire::WirePublicKey,
    pub stamp: PayloadStamp,
}

/// A gossip payload that tells what it says of itself.
pub trait DescribedPayload {
    /// The payload's kind, the key it names as its signer, and its stamp.
    fn facts(&self) -> PayloadFacts;
}

impl DescribedPayload for Presence {
    fn facts(&self) -> PayloadFacts {
        PayloadFacts {
            kind: SignedPayloadKind::Presence,
            signer: self.card,
            stamp: PayloadStamp::Seq(self.seq),
        }
    }
}

impl DescribedPayload for Departure {
    fn facts(&self) -> PayloadFacts {
        PayloadFacts {
            kind: SignedPayloadKind::Departure,
            signer: self.card,
            stamp: PayloadStamp::Seq(self.seq),
        }
    }
}

impl DescribedPayload for Unreachable {
    fn facts(&self) -> PayloadFacts {
        PayloadFacts {
            kind: SignedPayloadKind::Unreachable,
            signer: self.reporter,
            stamp: PayloadStamp::Ts(self.ts),
        }
    }
}

impl DescribedPayload for Infrastructure {
    fn facts(&self) -> PayloadFacts {
        PayloadFacts {
            kind: SignedPayloadKind::Infrastructure,
            signer: self.host,
            stamp: PayloadStamp::Ts(self.ts),
        }
    }
}

impl DescribedPayload for PresenceRequest {
    fn facts(&self) -> PayloadFacts {
        PayloadFacts {
            kind: SignedPayloadKind::PresenceRequest,
            signer: self.requester,
            stamp: PayloadStamp::Seq(self.seq),
        }
    }
}

impl DescribedPayload for Payload {
    fn facts(&self) -> PayloadFacts {
        on_each_payload_variant!(self, inner => inner.facts())
    }
}

/// Each rule a node drops a received gossip payload by, at the payload layer or at its admission (spec 3.4, 3.7, 3.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PayloadDropRule {
    /// A Presence or Departure signed by this node's own card.
    FromOwnCard,
    /// A stamp older than the announcement max age by this node's clock.
    OlderThanMaxAge,
    /// A Presence or Departure whose seq is not above the seq held for its card, or a Presence of a session that joined before the one held.
    NotNewerThanHeld,
    /// A Presence or Departure whose seq is not above the Departure held for its card.
    NotNewerThanDeparture,
    /// A Presence whose handle is outside the announced-handle grammar.
    HandleOutsideGrammar,
    /// An Unreachable report observed before the seq held for the card it reports.
    ReportOlderThanHeldSeq,
    /// An Unreachable report observed before this node last contacted the card it reports directly.
    ReportBeforeDirectContact,
    /// An Unreachable report about a card the table does not hold.
    ReportedCardUnknown,
    /// An Unreachable report about a card that departed.
    ReportedCardGone,
    /// An Unreachable report about this node observed before its last Presence.
    ReportOlderThanLastPresence,
    /// A `PresenceRequest` whose seq is not above the last one heard from its requester.
    NotAboveRequesterSeq,
    /// A `PresenceRequest` dated further ahead of this node's clock than the announcement max age.
    AheadOfMaxAge,
    /// An Infrastructure record whose ts is not above the one held for its host.
    RecordNotNewerThanHeld,
    /// An Infrastructure record whose ts is past the future bound of this node's clock.
    RecordPastFutureBound,
    /// Bytes longer than the wire limit.
    PastWireLimit,
    /// Bytes left over after a whole payload decoded.
    TrailingBytes,
    /// A payload whose zeroed encoding, which its mac or signature covers, does not encode.
    Unencodable,
    /// Bytes that do not decode as a payload.
    Malformed,
    /// A payload of a wire version this node does not speak.
    UnsupportedVersion,
    /// A relay URL longer than the wire allows.
    RelayUrlTooLong,
    /// An address listing more entries than the wire allows.
    AddrOverCap,
    /// A mac that the network key did not produce.
    MacMismatch,
    /// A signature its named signer did not make for its kind.
    SignatureMismatch,
    /// An Infrastructure record whose host the owner key did not certify.
    HostNotCertified,
    /// An Infrastructure record whose relay is no host relay.
    HostRelayRefused,
    /// An Infrastructure record whose address lists anything but exactly its relay.
    AddrRelaysNotTheHostRelay,
    /// A Presence whose `public` is not what a card sends.
    PublicNotAdmitted,
}

/// Why the payload layer refused bytes received on the topic, each cause one the opening checks apply.
#[derive(Debug, Clone, PartialEq, Eq)]
enum OpeningFailure {
    Codec(CodecError),
    Encode(EncodeError),
    Crypto(CryptoError),
    HostNotCertified,
    HostRelayRefused,
    AddrRelaysNotTheHostRelay,
    PublicNotAdmitted,
}

impl From<CodecError> for OpeningFailure {
    fn from(source: CodecError) -> Self {
        Self::Codec(source)
    }
}

impl From<EncodeError> for OpeningFailure {
    fn from(source: EncodeError) -> Self {
        Self::Encode(source)
    }
}

impl From<CryptoError> for OpeningFailure {
    fn from(source: CryptoError) -> Self {
        Self::Crypto(source)
    }
}

impl OpeningFailure {
    /// The drop rule the failure applies.
    const fn drop_rule(&self) -> PayloadDropRule {
        match self {
            Self::Codec(CodecError::PastWireLimit { .. })
            | Self::Encode(EncodeError::PastWireLimit { .. }) => PayloadDropRule::PastWireLimit,
            Self::Codec(CodecError::TrailingBytes) => PayloadDropRule::TrailingBytes,
            Self::Encode(EncodeError::Unencodable(_)) => PayloadDropRule::Unencodable,
            Self::Codec(CodecError::Malformed(_)) => PayloadDropRule::Malformed,
            Self::Codec(CodecError::UnsupportedVersion { .. }) => {
                PayloadDropRule::UnsupportedVersion
            }
            Self::Codec(CodecError::RelayUrlTooLong { .. }) => PayloadDropRule::RelayUrlTooLong,
            Self::Codec(CodecError::AddrOverCap) => PayloadDropRule::AddrOverCap,
            Self::Crypto(CryptoError::MacMismatch) => PayloadDropRule::MacMismatch,
            Self::Crypto(CryptoError::SignatureMismatch) => PayloadDropRule::SignatureMismatch,
            Self::HostNotCertified => PayloadDropRule::HostNotCertified,
            Self::HostRelayRefused => PayloadDropRule::HostRelayRefused,
            Self::AddrRelaysNotTheHostRelay => PayloadDropRule::AddrRelaysNotTheHostRelay,
            Self::PublicNotAdmitted => PayloadDropRule::PublicNotAdmitted,
        }
    }
}

/// Bytes received on the topic that the payload layer dropped: what they said of themselves when they decoded, and the rule that dropped them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PayloadRefusal {
    pub facts: Option<PayloadFacts>,
    pub rule: PayloadDropRule,
}

/// The signature a payload carries.
const fn signature_of(payload: &Payload) -> SignatureBytes {
    on_each_payload_variant!(payload, inner => inner.sig)
}

/// A structure that carries a mac and is written to the wire as `Self::Wired`.
trait MacCarrying: Clone {
    /// What the structure is encoded as.
    type Wired: Wire + From<Self>;

    /// The mac the structure carries.
    fn mac(&self) -> Mac;

    /// The structure with its mac replaced.
    fn with_mac(self, mac: Mac) -> Self;
}

impl MacCarrying for Payload {
    type Wired = Self;

    fn mac(&self) -> Mac {
        on_each_payload_variant!(self, inner => inner.mac)
    }

    fn with_mac(mut self, mac: Mac) -> Self {
        on_each_payload_variant!(&mut self, inner => inner.mac = mac);
        self
    }
}

impl MacCarrying for Request {
    type Wired = Self;

    fn mac(&self) -> Mac {
        match self {
            Self::Message(message) => message.mac,
            Self::Probe(probe) => probe.mac,
            Self::Introduce(introduce) => introduce.mac,
        }
    }

    fn with_mac(mut self, mac: Mac) -> Self {
        match &mut self {
            Self::Message(message) => message.mac = mac,
            Self::Probe(probe) => probe.mac = mac,
            Self::Introduce(introduce) => introduce.mac = mac,
        }
        self
    }
}

/// A direct response that carries a mac, which a `MessageAck` does not.
#[derive(Clone)]
enum MackedResponse {
    ProbeAck(ProbeAck),
    IntroduceAck(IntroduceAck),
}

/// A direct response told by whether it carries a mac.
enum ResponseByMac {
    Macked(MackedResponse),
    MacLess(MessageAck),
}

impl ResponseByMac {
    /// The response as a macked one, or as the `MessageAck` that carries no mac.
    fn of(response: Response) -> Self {
        match response {
            Response::MessageAck(message_ack) => Self::MacLess(message_ack),
            Response::ProbeAck(probe_ack) => Self::Macked(MackedResponse::ProbeAck(probe_ack)),
            Response::IntroduceAck(introduce_ack) => {
                Self::Macked(MackedResponse::IntroduceAck(introduce_ack))
            }
        }
    }
}

impl From<MackedResponse> for Response {
    fn from(macked: MackedResponse) -> Self {
        match macked {
            MackedResponse::ProbeAck(probe_ack) => Self::ProbeAck(probe_ack),
            MackedResponse::IntroduceAck(introduce_ack) => Self::IntroduceAck(introduce_ack),
        }
    }
}

impl MacCarrying for MackedResponse {
    type Wired = Response;

    fn mac(&self) -> Mac {
        match self {
            Self::ProbeAck(probe_ack) => probe_ack.mac,
            Self::IntroduceAck(introduce_ack) => introduce_ack.mac,
        }
    }

    fn with_mac(mut self, mac: Mac) -> Self {
        match &mut self {
            Self::ProbeAck(probe_ack) => probe_ack.mac = mac,
            Self::IntroduceAck(introduce_ack) => introduce_ack.mac = mac,
        }
        self
    }
}

/// The payload with its signature replaced.
const fn with_signature(mut payload: Payload, signature: SignatureBytes) -> Payload {
    on_each_payload_variant!(&mut payload, inner => inner.sig = signature);
    payload
}

/// The encoding of the structure with its mac zeroed, the bytes the mac covers.
fn mac_zeroed_encoding<T: MacCarrying>(structure: &T) -> Result<Vec<u8>, EncodeError> {
    encode(&T::Wired::from(structure.clone().with_mac(ZERO_MAC)))
}

/// The structure carrying the mac of its own zeroed encoding.
fn with_computed_mac<T: MacCarrying>(keys: &NetworkKeys, structure: T) -> Result<T, EncodeError> {
    let mac = keys.mac(&mac_zeroed_encoding(&structure)?);
    Ok(structure.with_mac(mac))
}

/// Checks the mac a structure carries against the network key, failing as the caller's error type with the encode or crypto error that refused it.
fn verify_mac<T: MacCarrying, Refusal: From<EncodeError> + From<CryptoError>>(
    keys: &NetworkKeys,
    structure: &T,
) -> Result<(), Refusal> {
    Ok(keys.verify_mac(&mac_zeroed_encoding(structure)?, &structure.mac())?)
}

/// Computes the structure's mac and encodes it with the mac set.
fn seal_with_mac<T: MacCarrying>(keys: &NetworkKeys, structure: T) -> Result<Vec<u8>, EncodeError> {
    encode(&T::Wired::from(with_computed_mac(keys, structure)?))
}

/// The encoding of the payload with its signature and mac zeroed, the bytes the signature covers.
fn signature_zeroed_encoding(payload: &Payload) -> Result<Vec<u8>, EncodeError> {
    encode(&with_signature(
        payload.clone().with_mac(ZERO_MAC),
        ZERO_SIGNATURE,
    ))
}

/// Accepts the payload only when its named signer signed it for its kind.
fn verify_signature(payload: &Payload) -> Result<(), OpeningFailure> {
    let (kind, signer_bytes) = signer_of(payload);
    let Ok(signer) = PublicKey::from_bytes(signer_bytes.as_bytes()) else {
        return Err(CryptoError::SignatureMismatch.into());
    };
    let signature = Signature::from_bytes(&signature_of(payload).0);
    Ok(verify_payload_signature(
        kind,
        &signer,
        &signature_zeroed_encoding(payload)?,
        &signature,
    )?)
}

/// Signs, macs and encodes a gossip payload, ready to broadcast.
///
/// # Errors
/// `SealError` for a signer key that is not the payload's own signer and for an encoding past the gossip frame limit.
pub fn seal_payload(
    keys: &NetworkKeys,
    signer: &SecretKey,
    payload: Payload,
) -> Result<Vec<u8>, SealError> {
    let (kind, signer_bytes) = signer_of(&payload);
    if signer.public().as_bytes() != signer_bytes.as_bytes() {
        return Err(SealError::SignerIsNotThePayloadSigner);
    }
    sign_then_mac(keys, kind, signer, payload)
}

/// Signs the payload, macs it and encodes it, refusing an encoding past the gossip frame.
fn sign_then_mac(
    keys: &NetworkKeys,
    kind: SignedPayloadKind,
    signer: &SecretKey,
    payload: Payload,
) -> Result<Vec<u8>, SealError> {
    let signature = sign_payload(kind, signer, &signature_zeroed_encoding(&payload)?);
    let with_signature_set = with_signature(payload, SignatureBytes(signature.to_bytes()));
    let encoded = seal_with_mac(keys, with_signature_set)?;
    if encoded.len() > LARGEST_GOSSIP_PAYLOAD_BYTES {
        return Err(SealError::OverGossipFrame {
            bytes: encoded.len(),
        });
    }
    Ok(encoded)
}

/// An Infrastructure record whose certificate, relay and address rules hold, carrying its relay parsed; only `open_described_payload` hands one out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidInfrastructure {
    record: Infrastructure,
    relay: RelayUrl,
}

impl ValidInfrastructure {
    /// The record as it arrived.
    #[must_use]
    pub const fn record(&self) -> &Infrastructure {
        &self.record
    }

    /// The record's relay, a host relay by construction.
    #[must_use]
    pub const fn relay(&self) -> &RelayUrl {
        &self.relay
    }
}

/// A gossip payload whose mac, signature and kind rules hold: each kind its wire structure, an Infrastructure record its validated type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenedPayload {
    Presence(Presence),
    Departure(Departure),
    Unreachable(Unreachable),
    Infrastructure(ValidInfrastructure),
    PresenceRequest(PresenceRequest),
}

impl DescribedPayload for OpenedPayload {
    fn facts(&self) -> PayloadFacts {
        match self {
            Self::Presence(presence) => presence.facts(),
            Self::Departure(departure) => departure.facts(),
            Self::Unreachable(report) => report.facts(),
            Self::Infrastructure(valid) => valid.record.facts(),
            Self::PresenceRequest(request) => request.facts(),
        }
    }
}

/// Accepts an Infrastructure record only when the owner certified its host, its relay is a host relay, and its address lists exactly that relay.
fn validated_infrastructure(
    owner: &PublicKey,
    infrastructure: Infrastructure,
) -> Result<ValidInfrastructure, OpeningFailure> {
    let certified = PublicKey::from_bytes(infrastructure.host.as_bytes()).is_ok_and(|host| {
        verify_host_certificate(owner, &host, &Signature::from_bytes(&infrastructure.cert.0))
            .is_ok()
    });
    if !certified {
        return Err(OpeningFailure::HostNotCertified);
    }
    let Some(relay) = host_relay_url(infrastructure.relay.as_str()) else {
        return Err(OpeningFailure::HostRelayRefused);
    };
    let addr_relays: Vec<Option<RelayUrl>> = infrastructure
        .addr
        .relays()
        .iter()
        .map(|url| url.as_str().parse().ok())
        .collect();
    if addr_relays != [Some(relay.clone())] {
        return Err(OpeningFailure::AddrRelaysNotTheHostRelay);
    }
    Ok(ValidInfrastructure {
        record: infrastructure,
        relay,
    })
}

/// The public facts a session announces: what its card says and when the session joined, in place of whatever the card says under that name, the time left out where it would take the facts past the cap.
pub(crate) fn public_facts_of_a_session(card_says: &[u8], joined_ms: u64) -> Vec<u8> {
    let Ok(mut facts) = serde_json::from_slice::<Map<String, Value>>(card_says) else {
        return card_says.to_vec();
    };
    let is_said_by_the_card = facts
        .insert(JOINED_FACT.to_owned(), Value::from(joined_ms))
        .is_some();
    let with_the_time = compact_json(&facts);
    if with_the_time.len() <= PUBLIC_MAX_BYTES {
        return with_the_time;
    }
    if !is_said_by_the_card {
        return card_says.to_vec();
    }
    facts.remove(JOINED_FACT);
    compact_json(&facts)
}

/// What a member says of itself, and when the session that said it joined, none for one that does not tell.
pub(crate) struct ToldPublicFacts {
    pub(crate) says: Vec<u8>,
    pub(crate) joined_ms: Option<u64>,
}

impl ToldPublicFacts {
    /// Tells the two apart in the public facts of a Presence or an introduction.
    pub(crate) fn of(public: &[u8]) -> Self {
        let mut facts = serde_json::from_slice::<Map<String, Value>>(public).unwrap_or_default();
        let joined_ms = facts.get(JOINED_FACT).and_then(Value::as_u64);
        let says = if joined_ms.is_some() {
            facts.remove(JOINED_FACT);
            compact_json(&facts)
        } else {
            public.to_vec()
        };
        Self { says, joined_ms }
    }
}

/// The mapping as compact JSON.
fn compact_json(mapping: &Map<String, Value>) -> Vec<u8> {
    Value::Object(mapping.clone()).to_string().into_bytes()
}

/// Accepts the public mapping of a Presence only when a card may carry it.
fn verify_presence_public(public: &[u8]) -> Result<(), OpeningFailure> {
    if is_card_public(public) {
        Ok(())
    } else {
        Err(OpeningFailure::PublicNotAdmitted)
    }
}

/// Opens a gossip payload when its mac, signature and kind's rules hold, or names the rule that dropped it and what the payload said of itself.
///
/// # Errors
/// `PayloadRefusal` for bytes that do not decode, a wrong mac, a wrong signature, or a failed infrastructure or presence rule, checked in that order.
pub(crate) fn open_described_payload(
    keys: &NetworkKeys,
    owner: &PublicKey,
    bytes: &[u8],
) -> Result<OpenedPayload, PayloadRefusal> {
    let payload: Payload = decode(bytes).map_err(|undecoded| PayloadRefusal {
        facts: None,
        rule: OpeningFailure::from(undecoded).drop_rule(),
    })?;
    let facts = payload.facts();
    let refused = |failure: OpeningFailure| PayloadRefusal {
        facts: Some(facts),
        rule: failure.drop_rule(),
    };
    verify_mac(keys, &payload).map_err(refused)?;
    verify_signature(&payload).map_err(refused)?;
    Ok(match payload {
        Payload::Presence(presence) => {
            verify_presence_public(&presence.public).map_err(refused)?;
            OpenedPayload::Presence(presence)
        }
        Payload::Departure(departure) => OpenedPayload::Departure(departure),
        Payload::Unreachable(report) => OpenedPayload::Unreachable(report),
        Payload::Infrastructure(infrastructure) => OpenedPayload::Infrastructure(
            validated_infrastructure(owner, infrastructure).map_err(refused)?,
        ),
        Payload::PresenceRequest(request) => OpenedPayload::PresenceRequest(request),
    })
}

/// Macs and encodes a direct request, ready to write to the stream.
///
/// # Errors
/// `EncodeError` when the request does not encode within the wire limit.
pub fn seal_request(keys: &NetworkKeys, request: Request) -> Result<Vec<u8>, EncodeError> {
    seal_with_mac(keys, request)
}

/// Decodes a direct request and accepts it only when its mac verifies.
///
/// # Errors
/// `OpenError` for bytes that do not decode and for a wrong mac.
pub fn open_request(keys: &NetworkKeys, bytes: &[u8]) -> Result<Request, OpenError> {
    let request: Request = decode(bytes)?;
    verify_mac::<Request, OpenError>(keys, &request)?;
    Ok(request)
}

/// Macs and encodes a direct response, ready to write to the stream.
///
/// # Errors
/// `EncodeError` when the response does not encode within the wire limit.
pub(crate) fn seal_response(
    keys: &NetworkKeys,
    response: Response,
) -> Result<Vec<u8>, EncodeError> {
    match ResponseByMac::of(response) {
        ResponseByMac::Macked(macked) => seal_with_mac(keys, macked),
        ResponseByMac::MacLess(message_ack) => encode(&Response::MessageAck(message_ack)),
    }
}

/// Decodes a direct response and accepts it only when its mac verifies.
///
/// # Errors
/// `OpenError` for bytes that do not decode and for a wrong mac.
pub fn open_response(keys: &NetworkKeys, bytes: &[u8]) -> Result<Response, OpenError> {
    match ResponseByMac::of(decode(bytes)?) {
        ResponseByMac::Macked(macked) => {
            verify_mac::<MackedResponse, OpenError>(keys, &macked)?;
            Ok(Response::from(macked))
        }
        ResponseByMac::MacLess(message_ack) => Ok(Response::MessageAck(message_ack)),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::card::DESCRIPTION_FIELD;
    use crate::card::tests::{SPEC_PUBLIC_CAP_BYTES, public_mapping_of_bytes};
    use crate::crypto::{KEY_LEN, NetworkSecret, sign_host_certificate};
    use crate::seeded_draws::Draws;
    use crate::shown_card::tests::largest_card_as_it_travels;
    use crate::test_waits::secret_key;
    use crate::wire::{
        Addr, Departure, Infrastructure, Introduce, IntroduceAck, Message, MessageAck, Presence,
        PresenceRequest, Probe, ProbeAck, Unreachable, Version, WireRelayUrl,
    };
    use std::num::{NonZeroU32, NonZeroU64};

    const NETWORK_SECRET: NetworkSecret = NetworkSecret::from_bytes([7; KEY_LEN]);
    const OTHER_NETWORK_SECRET: NetworkSecret = NetworkSecret::from_bytes([8; KEY_LEN]);

    /// Signs, macs and encodes a gossip payload with any key, so a test can forge a payload its named signer never signed.
    ///
    /// # Errors
    /// `SealError` for an encoding past the gossip frame limit.
    pub fn sealed_by_any_key(
        keys: &NetworkKeys,
        signer: &SecretKey,
        payload: Payload,
    ) -> Result<Vec<u8>, SealError> {
        let (kind, _named_signer) = signer_of(&payload);
        sign_then_mac(keys, kind, signer, payload)
    }

    impl From<OpenedPayload> for Payload {
        /// The wire structure an opened payload carries.
        fn from(opened: OpenedPayload) -> Self {
            match opened {
                OpenedPayload::Presence(presence) => Self::Presence(presence),
                OpenedPayload::Departure(departure) => Self::Departure(departure),
                OpenedPayload::Unreachable(report) => Self::Unreachable(report),
                OpenedPayload::Infrastructure(valid) => Self::Infrastructure(valid.record),
                OpenedPayload::PresenceRequest(request) => Self::PresenceRequest(request),
            }
        }
    }

    fn keys() -> NetworkKeys {
        NetworkKeys::derive(&NETWORK_SECRET)
    }

    const SESSION_JOINED_MS: u64 = 1_700_000_123_456;
    /// What the time a session joined takes beside another fact: a comma, the name, and the 13 digits of a time of this century.
    const BYTES_OF_THE_JOIN: usize = ",\"joined\":1700000123456".len();
    const MAPPING_SIZES_AROUND_THE_CAP: usize = 64;
    /// What a card may itself say under the name of the join, no session's time among them.
    const SAID_BY_A_CARD_AS_ITS_JOIN: [&str; 4] = ["7", "99999999999999", "\"in 2024\"", "[1]"];

    #[test]
    fn doubled_key_decision_8_public_facts_tell_the_join_wherever_it_fits_and_always_all_the_card_says_besides()
     {
        for size in 0..=MAPPING_SIZES_AROUND_THE_CAP {
            let bytes = SPEC_PUBLIC_CAP_BYTES - size;
            let card_says = public_mapping_of_bytes(bytes);
            let fits = bytes + BYTES_OF_THE_JOIN <= SPEC_PUBLIC_CAP_BYTES;

            let public = public_facts_of_a_session(&card_says, SESSION_JOINED_MS);
            let told = ToldPublicFacts::of(&public);

            assert!(is_card_public(&public), "{bytes}");
            assert_eq!(told.says, card_says, "{bytes}");
            assert_eq!(told.joined_ms, fits.then_some(SESSION_JOINED_MS), "{bytes}");
        }
    }

    #[test]
    fn doubled_key_decision_8_what_a_card_says_as_its_join_is_never_told_as_the_join_of_the_session()
     {
        for said in SAID_BY_A_CARD_AS_ITS_JOIN {
            let short = format!(r#"{{"joined":{said},"k":"x"}}"#).into_bytes();
            let filler = "x".repeat(1 + SPEC_PUBLIC_CAP_BYTES - short.len());
            let full = format!(r#"{{"joined":{said},"k":"{filler}"}}"#).into_bytes();
            assert_eq!(full.len(), SPEC_PUBLIC_CAP_BYTES);

            let told_short =
                ToldPublicFacts::of(&public_facts_of_a_session(&short, SESSION_JOINED_MS));
            let public_of_full = public_facts_of_a_session(&full, SESSION_JOINED_MS);
            let told_full = ToldPublicFacts::of(&public_of_full);

            assert_eq!(told_short.joined_ms, Some(SESSION_JOINED_MS), "{said}");
            assert_eq!(told_short.says, br#"{"k":"x"}"#, "{said}");
            assert!(is_card_public(&public_of_full), "{said}");
            assert_eq!(
                told_full.joined_ms,
                (said.len() >= SESSION_JOINED_MS.to_string().len()).then_some(SESSION_JOINED_MS),
                "{said}"
            );
            assert_eq!(
                told_full.says,
                format!(r#"{{"k":"{filler}"}}"#).into_bytes(),
                "{said}"
            );
        }
    }

    fn other_network() -> NetworkKeys {
        NetworkKeys::derive(&OTHER_NETWORK_SECRET)
    }

    fn public_bytes(seed: u8) -> wire::WirePublicKey {
        wire::WirePublicKey::from(secret_key(seed).public())
    }

    fn unsealed_departure(card_seed: u8) -> Payload {
        Payload::Departure(Departure {
            v: Version::CURRENT,
            card: public_bytes(card_seed),
            seq: 41,
            mac: ZERO_MAC,
            sig: ZERO_SIGNATURE,
        })
    }

    #[test]
    fn spec_3_4_sealed_departure_opens_with_the_cards_signature_and_a_mac() {
        let sealed = seal_payload(&keys(), &secret_key(1), unsealed_departure(1)).unwrap();

        let opened = open_described_payload(&keys(), &owner_public(), &sealed).unwrap();

        let Payload::Departure(departure) = Payload::from(opened) else {
            panic!("a departure was sealed");
        };
        let zeroed = encode(&unsealed_departure(1)).unwrap();
        assert_eq!(
            departure.sig.0,
            sign_payload(SignedPayloadKind::Departure, &secret_key(1), &zeroed).to_bytes()
        );
        assert_ne!(departure.mac, ZERO_MAC);
        assert_eq!(
            decode::<Payload>(&sealed).unwrap(),
            Payload::Departure(departure)
        );
    }

    fn without_authentication(payload: Payload) -> Payload {
        with_signature(payload, ZERO_SIGNATURE).with_mac(ZERO_MAC)
    }

    const REPORTED_CARD_SEED: u8 = 1;
    const REPORTER_SEED: u8 = 2;
    const FOREIGN_SEED: u8 = 3;

    fn unsealed_presence() -> Payload {
        Payload::Presence(Presence {
            v: Version::CURRENT,
            card: public_bytes(REPORTED_CARD_SEED),
            handle: "alice".to_owned(),
            public: b"{}".to_vec(),
            attached: true,
            addr: Addr::from_endpoint_report(
                ["https://relay.example/".to_owned()],
                std::iter::empty(),
            ),
            seq: 5,
            mac: ZERO_MAC,
            sig: ZERO_SIGNATURE,
        })
    }

    fn unsealed_unreachable() -> Payload {
        Payload::Unreachable(Unreachable {
            v: Version::CURRENT,
            card: public_bytes(REPORTED_CARD_SEED),
            reporter: public_bytes(REPORTER_SEED),
            ts: 1_700_000_000,
            mac: ZERO_MAC,
            sig: ZERO_SIGNATURE,
        })
    }

    fn unsealed_presence_request() -> Payload {
        Payload::PresenceRequest(PresenceRequest {
            v: Version::CURRENT,
            requester: public_bytes(REPORTER_SEED),
            seq: 1_700_000_000_007,
            mac: ZERO_MAC,
            sig: ZERO_SIGNATURE,
        })
    }

    #[test]
    fn spec_3_4_each_kind_is_signed_by_its_own_signer_and_by_no_other_key() {
        let kinds_with_their_signer_seed = [
            (unsealed_presence(), REPORTED_CARD_SEED),
            (unsealed_departure(REPORTED_CARD_SEED), REPORTED_CARD_SEED),
            (unsealed_unreachable(), REPORTER_SEED),
            (unsealed_presence_request(), REPORTER_SEED),
        ];

        for (payload, signer_seed) in kinds_with_their_signer_seed {
            let sealed = seal_payload(&keys(), &secret_key(signer_seed), payload.clone()).unwrap();
            assert_eq!(opened(&sealed), Ok(payload.clone()));
            for other_seed in [REPORTED_CARD_SEED, REPORTER_SEED, FOREIGN_SEED]
                .into_iter()
                .filter(|seed| *seed != signer_seed)
            {
                assert_eq!(
                    seal_payload(&keys(), &secret_key(other_seed), payload.clone()),
                    Err(SealError::SignerIsNotThePayloadSigner)
                );
            }
        }
    }

    fn forged_by(foreign_seed: u8, payload: Payload) -> Vec<u8> {
        sealed_by_any_key(&keys(), &secret_key(foreign_seed), payload).unwrap()
    }

    #[test]
    fn test_10_payload_signed_by_a_key_other_than_its_signer_is_dropped() {
        let departure_signed_by_foreign_key =
            forged_by(FOREIGN_SEED, unsealed_departure(REPORTED_CARD_SEED));
        let unreachable_signed_by_the_reported_card =
            forged_by(REPORTED_CARD_SEED, unsealed_unreachable());
        let presence_request_signed_by_foreign_key =
            forged_by(FOREIGN_SEED, unsealed_presence_request());

        assert_eq!(
            opened_or_rule(&departure_signed_by_foreign_key),
            Err(PayloadDropRule::SignatureMismatch)
        );
        assert_eq!(
            opened_or_rule(&unreachable_signed_by_the_reported_card),
            Err(PayloadDropRule::SignatureMismatch)
        );
        assert_eq!(
            opened_or_rule(&presence_request_signed_by_foreign_key),
            Err(PayloadDropRule::SignatureMismatch)
        );
    }

    const SIGNATURE_BYTES_AT_END: usize = Signature::LENGTH;
    const MAC_BYTES_FROM_END_OF_DEPARTURE: usize = SIGNATURE_BYTES_AT_END + MAC_LEN;
    const SEQ_BYTE_FROM_END_OF_DEPARTURE: usize = MAC_BYTES_FROM_END_OF_DEPARTURE + 1;

    #[test]
    fn test_27_tampered_payload_is_dropped_by_its_mac_before_its_signature() {
        let sealed = seal_payload(&keys(), &secret_key(1), unsealed_departure(1)).unwrap();

        for position in 0..sealed.len() {
            let mut tampered = sealed.clone();
            tampered[position] ^= 1;
            assert!(opened_or_rule(&tampered).is_err(), "byte {position}");
        }
        let mut seq_tampered = sealed.clone();
        seq_tampered[sealed.len() - SEQ_BYTE_FROM_END_OF_DEPARTURE] ^= 1;
        assert_eq!(
            opened_or_rule(&seq_tampered),
            Err(PayloadDropRule::MacMismatch)
        );
        let mut forged_with_broken_mac =
            forged_by(FOREIGN_SEED, unsealed_departure(REPORTED_CARD_SEED));
        let last_mac_byte = forged_with_broken_mac.len() - SIGNATURE_BYTES_AT_END - 1;
        forged_with_broken_mac[last_mac_byte] ^= 1;
        assert_eq!(
            opened_or_rule(&forged_with_broken_mac),
            Err(PayloadDropRule::MacMismatch)
        );
    }

    #[test]
    fn spec_3_4_payload_edited_and_remacked_under_the_network_key_fails_its_signature() {
        let sealed = seal_payload(&keys(), &secret_key(1), unsealed_departure(1)).unwrap();
        let Payload::Departure(mut departure) = decode::<Payload>(&sealed).unwrap() else {
            panic!("a departure was sealed");
        };
        departure.seq += 1;
        let edited = Payload::Departure(departure);
        let remacked = with_computed_mac(&keys(), edited).unwrap();

        assert_eq!(
            opened_or_rule(&encode(&remacked).unwrap()),
            Err(PayloadDropRule::SignatureMismatch)
        );
    }

    #[test]
    fn spec_3_4_payload_macked_under_another_network_is_dropped() {
        let sealed = seal_payload(&other_network(), &secret_key(1), unsealed_departure(1)).unwrap();

        assert_eq!(opened_or_rule(&sealed), Err(PayloadDropRule::MacMismatch));
    }

    const OWNER_SEED: u8 = 4;
    const HOST_SEED: u8 = 5;
    const IMPOSTOR_OWNER_SEED: u8 = 6;
    const HOST_RELAY: &str = "https://relay.example";

    fn owner_public() -> PublicKey {
        secret_key(OWNER_SEED).public()
    }

    fn host_certificate(owner_seed: u8, host_seed: u8) -> SignatureBytes {
        SignatureBytes(
            sign_host_certificate(&secret_key(owner_seed), &secret_key(host_seed).public())
                .to_bytes(),
        )
    }

    fn unsealed_infrastructure(
        relay: &str,
        addr_relays: &[&str],
        certificate: SignatureBytes,
    ) -> Payload {
        Payload::Infrastructure(Infrastructure {
            v: Version::CURRENT,
            host: public_bytes(HOST_SEED),
            relay: WireRelayUrl::try_from(relay.to_owned()).unwrap(),
            addr: Addr::from_endpoint_report(
                addr_relays.iter().map(|url| (*url).to_owned()),
                std::iter::empty(),
            ),
            ts: 1_700_000_000,
            cert: certificate,
            mac: ZERO_MAC,
            sig: ZERO_SIGNATURE,
        })
    }

    fn certified_infrastructure(relay: &str, addr_relays: &[&str]) -> Payload {
        unsealed_infrastructure(relay, addr_relays, host_certificate(OWNER_SEED, HOST_SEED))
    }

    #[test]
    fn test_27_certified_infrastructure_signed_by_its_host_is_accepted() {
        let payload = certified_infrastructure(HOST_RELAY, &[HOST_RELAY]);
        let sealed = seal_payload(&keys(), &secret_key(HOST_SEED), payload.clone()).unwrap();

        assert_eq!(opened(&sealed), Ok(payload));
    }

    #[test]
    fn test_27_infrastructure_signed_by_a_key_other_than_its_host_is_dropped() {
        let payload = certified_infrastructure(HOST_RELAY, &[HOST_RELAY]);
        let sealed = forged_by(FOREIGN_SEED, payload);

        assert_eq!(
            opened_or_rule(&sealed),
            Err(PayloadDropRule::SignatureMismatch)
        );
    }

    #[test]
    fn test_27_infrastructure_from_a_host_the_owner_never_certified_is_dropped() {
        let certificates_that_do_not_certify_the_host = [
            host_certificate(IMPOSTOR_OWNER_SEED, HOST_SEED),
            host_certificate(OWNER_SEED, FOREIGN_SEED),
            ZERO_SIGNATURE,
        ];

        for certificate in certificates_that_do_not_certify_the_host {
            let payload = unsealed_infrastructure(HOST_RELAY, &[HOST_RELAY], certificate);
            let sealed = seal_payload(&keys(), &secret_key(HOST_SEED), payload).unwrap();

            assert_eq!(
                opened_or_rule(&sealed),
                Err(PayloadDropRule::HostNotCertified)
            );
        }
    }

    #[test]
    fn spec_3_7_infrastructure_with_a_relay_that_is_no_url_is_dropped() {
        let payload = certified_infrastructure("no relay url", &["no relay url"]);
        let sealed = seal_payload(&keys(), &secret_key(HOST_SEED), payload).unwrap();

        assert_eq!(
            opened_or_rule(&sealed),
            Err(PayloadDropRule::HostRelayRefused)
        );
    }

    /// Spec 3.3 and 3.8: a record whose relay the network configuration would refuse is dropped, so nothing of it is held or saved.
    #[test]
    fn spec_3_3_infrastructure_with_a_relay_the_configuration_refuses_is_dropped() {
        let plain_http_relay = "http://relay.example/";
        let payload = certified_infrastructure(plain_http_relay, &[plain_http_relay]);
        let sealed = seal_payload(&keys(), &secret_key(HOST_SEED), payload).unwrap();

        assert_eq!(
            opened_or_rule(&sealed),
            Err(PayloadDropRule::HostRelayRefused)
        );
    }

    #[test]
    fn spec_3_7_infrastructure_addr_must_list_exactly_the_hosts_relay_as_parsed_urls() {
        let other_relay = "https://other-relay.example";
        let addr_relays_that_are_not_exactly_the_relay: [&[&str]; 4] = [
            &[],
            &[other_relay],
            &[HOST_RELAY, other_relay],
            &[HOST_RELAY, HOST_RELAY],
        ];
        for addr_relays in addr_relays_that_are_not_exactly_the_relay {
            let payload = certified_infrastructure(HOST_RELAY, addr_relays);
            let sealed = seal_payload(&keys(), &secret_key(HOST_SEED), payload).unwrap();

            assert_eq!(
                opened_or_rule(&sealed),
                Err(PayloadDropRule::AddrRelaysNotTheHostRelay),
                "{addr_relays:?}"
            );
        }
        let same_relay_spelled_differently =
            certified_infrastructure(HOST_RELAY, &["https://RELAY.example/"]);
        let sealed = seal_payload(
            &keys(),
            &secret_key(HOST_SEED),
            same_relay_spelled_differently.clone(),
        )
        .unwrap();

        assert_eq!(opened(&sealed), Ok(same_relay_spelled_differently));
    }

    const SPEC_GOSSIP_FRAME_BYTES: usize = 4096;
    const SPEC_GOSSIP_LAYER_OVERHEAD_BYTES: usize = 38;
    const SPEC_LARGEST_GOSSIP_PAYLOAD_BYTES: usize =
        SPEC_GOSSIP_FRAME_BYTES - SPEC_GOSSIP_LAYER_OVERHEAD_BYTES;
    const TWO_BYTE_LENGTH_PREFIX_EXTRA_BYTES: usize = 1;

    fn public_bytes_to_reach(encoded_bytes: usize, without_public: usize) -> usize {
        encoded_bytes
            .checked_sub(without_public)
            .and_then(|remaining| remaining.checked_sub(TWO_BYTE_LENGTH_PREFIX_EXTRA_BYTES))
            .unwrap()
    }

    fn presence_encoding_to_bytes(encoded_bytes: usize) -> Payload {
        let Payload::Presence(presence) = unsealed_presence() else {
            panic!("a presence was built");
        };
        let empty_public = Presence {
            public: Vec::new(),
            ..presence
        };
        let without_public = encode(&Payload::Presence(empty_public.clone()))
            .unwrap()
            .len();
        Payload::Presence(Presence {
            public: vec![b' '; public_bytes_to_reach(encoded_bytes, without_public)],
            ..empty_public
        })
    }

    #[test]
    fn spec_3_7_payload_past_the_gossip_frame_less_its_overhead_is_refused_before_send() {
        let at_the_limit = presence_encoding_to_bytes(SPEC_LARGEST_GOSSIP_PAYLOAD_BYTES);
        let one_past = presence_encoding_to_bytes(SPEC_LARGEST_GOSSIP_PAYLOAD_BYTES + 1);

        let sealed = seal_payload(&keys(), &secret_key(REPORTED_CARD_SEED), at_the_limit).unwrap();

        assert_eq!(sealed.len(), SPEC_LARGEST_GOSSIP_PAYLOAD_BYTES);
        assert_eq!(
            seal_payload(&keys(), &secret_key(REPORTED_CARD_SEED), one_past),
            Err(SealError::OverGossipFrame {
                bytes: SPEC_LARGEST_GOSSIP_PAYLOAD_BYTES + 1
            })
        );
    }

    fn presence_with_public(public: Vec<u8>) -> Payload {
        let Payload::Presence(presence) = unsealed_presence() else {
            panic!("a presence was built");
        };
        Payload::Presence(Presence { public, ..presence })
    }

    fn sealed_presence_with_public(public: Vec<u8>) -> Vec<u8> {
        let payload = presence_with_public(public);
        seal_payload(&keys(), &secret_key(REPORTED_CARD_SEED), payload).unwrap()
    }

    fn opened(sealed: &[u8]) -> Result<Payload, PayloadDropRule> {
        opened_or_rule(sealed)
            .map(Payload::from)
            .map(without_authentication)
    }

    /// What the payload layer makes of received bytes: the opened payload, or the rule that dropped them.
    fn opened_or_rule(bytes: &[u8]) -> Result<OpenedPayload, PayloadDropRule> {
        open_described_payload(&keys(), &owner_public(), bytes).map_err(|refusal| refusal.rule)
    }

    /// Spec 3.5 and 3.7: a Presence whose `public` mapping is past 3072 bytes is dropped, one at 3072 bytes is accepted.
    #[test]
    fn spec_3_7_presence_whose_public_is_past_3072_bytes_is_dropped() {
        let at_the_cap = public_mapping_of_bytes(SPEC_PUBLIC_CAP_BYTES);
        let one_past = public_mapping_of_bytes(SPEC_PUBLIC_CAP_BYTES + 1);

        assert_eq!(
            opened(&sealed_presence_with_public(at_the_cap.clone())),
            Ok(presence_with_public(at_the_cap))
        );
        assert_eq!(
            opened(&sealed_presence_with_public(one_past)),
            Err(PayloadDropRule::PublicNotAdmitted)
        );
    }

    #[test]
    fn a_presence_that_shows_the_largest_card_is_taken_as_it_was_sent_its_first_line_under_description()
     {
        let public = largest_card_as_it_travels();
        let shown: serde_json::Value = serde_json::from_slice(&public).unwrap();

        assert_eq!(
            opened(&sealed_presence_with_public(public.clone())),
            Ok(presence_with_public(public))
        );
        assert_eq!(shown[DESCRIPTION_FIELD], "Anna");
    }

    /// Spec 3.5 and 3.7: a Presence whose `public` is not a JSON mapping, as a card's `public` always is, is dropped.
    #[test]
    fn spec_3_7_presence_whose_public_is_no_json_mapping_is_dropped() {
        let not_a_mapping: [&[u8]; 6] = [
            b"",
            b"[]",
            b"\"text\"",
            b"null",
            b"{\"k\":1",
            b"{\"k\":1}{}",
        ];

        for public in not_a_mapping {
            assert_eq!(
                opened(&sealed_presence_with_public(public.to_vec())),
                Err(PayloadDropRule::PublicNotAdmitted),
                "{}",
                String::from_utf8_lossy(public)
            );
        }
    }

    /// Spec 3.5 and 3.7: a Presence whose `public` names a key twice, written plainly, escaped or nested, or holds an integer past 64 bits, which no card's `public` serializes to, is dropped.
    #[test]
    fn spec_3_7_presence_whose_public_no_card_sends_is_dropped() {
        let no_card_sends: [&[u8]; 5] = [
            br#"{"a":1,"\u0061":2}"#,
            br#"{"a":1,"a":2}"#,
            br#"{"x":{"a":1,"a":2}}"#,
            br#"{"a":18446744073709551616}"#,
            br#"{"a":-9223372036854775809}"#,
        ];

        for public in no_card_sends {
            assert_eq!(
                opened(&sealed_presence_with_public(public.to_vec())),
                Err(PayloadDropRule::PublicNotAdmitted),
                "{}",
                String::from_utf8_lossy(public)
            );
        }
    }

    const MESSAGE_ID: [u8; 16] = *b"fedcba9876543210";
    const NONCE: [u8; 16] = *b"0123456789abcdef";

    fn unsealed_message_with_body(body: String) -> Request {
        Request::Message(Message {
            v: Version::CURRENT,
            id: MESSAGE_ID,
            to: public_bytes(REPORTER_SEED),
            handle: "alice".to_owned(),
            attached: true,
            sent_at: 1_700_000_000,
            body,
            mac: ZERO_MAC,
        })
    }

    fn unsealed_requests() -> [Request; 3] {
        [
            unsealed_message_with_body("hello".to_owned()),
            Request::Probe(Probe {
                v: Version::CURRENT,
                nonce: NONCE,
                mac: ZERO_MAC,
            }),
            Request::Introduce(Introduce {
                v: Version::CURRENT,
                handle: Some("alice".to_owned()),
                public: b"{}".to_vec(),
                attached: false,
                addr: Addr::from_endpoint_report(
                    ["https://relay.example/".to_owned()],
                    std::iter::empty(),
                ),
                mac: ZERO_MAC,
            }),
        ]
    }

    fn unsealed_macked_responses() -> [MackedResponse; 2] {
        [
            MackedResponse::ProbeAck(ProbeAck {
                v: Version::CURRENT,
                nonce: NONCE,
                attached: true,
                mac: ZERO_MAC,
            }),
            MackedResponse::IntroduceAck(IntroduceAck {
                v: Version::CURRENT,
                handle: None,
                public: Vec::new(),
                attached: true,
                addr: Addr::from_endpoint_report(
                    ["https://relay.example/".to_owned()],
                    std::iter::empty(),
                ),
                mac: ZERO_MAC,
            }),
        ]
    }

    fn message_ack() -> Response {
        Response::MessageAck(MessageAck {
            v: Version::CURRENT,
            id: MESSAGE_ID,
            accepted: false,
            attached: true,
            reason: Some("card_invalid".to_owned()),
        })
    }

    #[test]
    fn spec_3_4_sealed_request_carries_the_keyed_mac_of_its_zero_mac_encoding() {
        for request in unsealed_requests() {
            let expected_mac = keys().mac(&encode(&request).unwrap());

            let sealed = seal_request(&keys(), request.clone()).unwrap();

            assert_eq!(
                open_request(&keys(), &sealed),
                Ok(request.with_mac(expected_mac))
            );
        }
    }

    #[test]
    fn test_9_request_with_a_wrong_mac_is_dropped() {
        for request in unsealed_requests() {
            let sealed = seal_request(&keys(), request.clone()).unwrap();
            let sealed_under_other_network = seal_request(&other_network(), request).unwrap();

            assert_eq!(
                open_request(&keys(), &sealed_under_other_network),
                Err(OpenError::Crypto(CryptoError::MacMismatch))
            );
            for position in 0..sealed.len() {
                let mut tampered = sealed.clone();
                tampered[position] ^= 1;
                assert!(open_request(&keys(), &tampered).is_err(), "byte {position}");
            }
        }
    }

    #[test]
    fn spec_3_4_response_with_a_mac_field_is_sealed_and_dropped_on_a_wrong_mac() {
        for response in unsealed_macked_responses() {
            let expected_mac = keys().mac(&encode(&Response::from(response.clone())).unwrap());

            let sealed = seal_response(&keys(), Response::from(response.clone())).unwrap();
            let sealed_under_other_network =
                seal_response(&other_network(), Response::from(response.clone())).unwrap();

            assert_eq!(
                open_response(&keys(), &sealed),
                Ok(Response::from(response.with_mac(expected_mac)))
            );
            assert_eq!(
                open_response(&keys(), &sealed_under_other_network),
                Err(OpenError::Crypto(CryptoError::MacMismatch))
            );
            for position in 0..sealed.len() {
                let mut tampered = sealed.clone();
                tampered[position] ^= 1;
                assert!(
                    open_response(&keys(), &tampered).is_err(),
                    "byte {position}"
                );
            }
        }
    }

    #[test]
    fn spec_3_6_message_ack_has_no_mac_field_so_it_travels_as_encoded() {
        let sealed = seal_response(&other_network(), message_ack()).unwrap();

        assert_eq!(sealed, encode(&message_ack()).unwrap());
        assert_eq!(open_response(&keys(), &sealed), Ok(message_ack()));
    }

    #[test]
    fn spec_3_14_a_request_past_the_wire_limit_is_not_sealed_and_names_its_size() {
        let bytes_beside_the_body = encode(&unsealed_message_with_body(String::new()))
            .unwrap()
            .len()
            .saturating_sub(EMPTY_BODY_LENGTH_VARINT_BYTES);
        let past_the_limit = unsealed_message_with_body("b".repeat(SPEC_WIRE_LIMIT_BYTES));

        let refusal = seal_request(&keys(), past_the_limit).unwrap_err();

        assert_eq!(
            refusal,
            EncodeError::PastWireLimit {
                bytes: bytes_beside_the_body
                    + SPEC_WIRE_LIMIT_BODY_LENGTH_VARINT_BYTES
                    + SPEC_WIRE_LIMIT_BYTES
            }
        );
    }

    const SPEC_WIRE_LIMIT_BYTES: usize = 1_114_112;
    const EMPTY_BODY_LENGTH_VARINT_BYTES: usize = 1;
    const SPEC_WIRE_LIMIT_BODY_LENGTH_VARINT_BYTES: usize = 3;
    const SPEC_RELAY_URLS_PER_ADDR_CAP: u8 = 4;
    const RELAY_URLS_PAST_THE_COUNT_CAP: u8 = 5;
    const SPEC_RELAY_URL_CAP_BYTES: usize = 128;
    const VERSION_BYTE_INDEX: usize = 1;
    const UNSUPPORTED_VERSION: u8 = 2;
    const PRESENCE_RELAY: &str = "https://relay.example/";
    const RELAY_PADDING: u8 = b'a';
    const LENGTH_128_VARINT: [u8; 2] = [0x80, 0x01];
    const LENGTH_129_VARINT: [u8; 2] = [0x81, 0x01];
    const TRAILING_BYTE: u8 = 0;
    const PLAIN_HTTP_RELAY: &str = "http://relay.example/";
    const OTHER_RELAY: &str = "https://other-relay.example";
    const NOT_A_JSON_MAPPING: &[u8] = b"[]";

    fn sealed_presence_with_relays(relays: &[String]) -> Vec<u8> {
        let Payload::Presence(presence) = unsealed_presence() else {
            panic!("a presence was built");
        };
        let payload = Payload::Presence(Presence {
            addr: Addr::from_endpoint_report(relays.iter().cloned(), std::iter::empty()),
            ..presence
        });
        seal_payload(&keys(), &secret_key(REPORTED_CARD_SEED), payload).unwrap()
    }

    fn position_of(bytes: &[u8], wanted: &[u8]) -> usize {
        bytes
            .windows(wanted.len())
            .position(|window| window == wanted)
            .unwrap()
    }

    fn sealed_presence() -> Vec<u8> {
        seal_payload(
            &keys(),
            &secret_key(REPORTED_CARD_SEED),
            unsealed_presence(),
        )
        .unwrap()
    }

    /// A sealed Presence whose one relay URL is spliced one byte past the cap, its length prefix with it.
    fn presence_with_a_relay_url_past_the_cap() -> Vec<u8> {
        let url = relay_padded_to(PRESENCE_RELAY, SPEC_RELAY_URL_CAP_BYTES);
        let sealed = sealed_presence_with_relays(std::slice::from_ref(&url));
        with_every_relay_url_one_byte_longer(&sealed, &url)
    }

    /// The relay with padding appended up to the given length in bytes.
    fn relay_padded_to(relay: &str, length: usize) -> String {
        let mut padded = relay.as_bytes().to_vec();
        padded.resize(length, RELAY_PADDING);
        String::from_utf8(padded).unwrap()
    }

    /// A sealed Presence at the relay URL count cap, spliced to hold one relay URL more, its count with it.
    fn presence_with_one_relay_url_past_the_count_cap() -> Vec<u8> {
        let relays = vec![PRESENCE_RELAY.to_owned(); usize::from(SPEC_RELAY_URLS_PER_ADDR_CAP)];
        let sealed = sealed_presence_with_relays(&relays);
        let one_relay = [
            [u8::try_from(PRESENCE_RELAY.len()).unwrap()].as_slice(),
            PRESENCE_RELAY.as_bytes(),
        ]
        .concat();
        let counted = [[SPEC_RELAY_URLS_PER_ADDR_CAP].as_slice(), &one_relay].concat();
        let (before, from_the_count) = sealed.split_at(position_of(&sealed, &counted));
        let after = from_the_count.strip_prefix(counted.as_slice()).unwrap();
        [
            before,
            &[RELAY_URLS_PAST_THE_COUNT_CAP],
            &one_relay,
            &one_relay,
            after,
        ]
        .concat()
    }

    fn refused_by_the_payload_layer(bytes: &[u8]) -> PayloadRefusal {
        open_described_payload(&keys(), &owner_public(), bytes).unwrap_err()
    }

    /// Observability decision 9: each input meets one payload-layer rule alone, and the refusal names that rule.
    #[test]
    fn observability_decision_9_a_payload_the_payload_layer_refuses_is_named_by_the_one_rule_it_meets()
     {
        let presence_facts = Some(unsealed_presence().facts());
        let infrastructure = |relay: &str, addr_relays: &[&str], certificate| {
            let payload = unsealed_infrastructure(relay, addr_relays, certificate);
            let facts = Some(payload.facts());
            let sealed = seal_payload(&keys(), &secret_key(HOST_SEED), payload).unwrap();
            (sealed, facts)
        };
        let certified = host_certificate(OWNER_SEED, HOST_SEED);
        let mut with_another_version = sealed_presence();
        with_another_version[VERSION_BYTE_INDEX] = UNSUPPORTED_VERSION;
        let whole = sealed_presence();
        let (_last_byte, truncated) = whole.split_last().unwrap();
        let mut with_a_trailing_byte = sealed_presence();
        with_a_trailing_byte.push(TRAILING_BYTE);
        let cases = [
            (
                (vec![0; SPEC_WIRE_LIMIT_BYTES + 1], None),
                PayloadDropRule::PastWireLimit,
            ),
            ((with_a_trailing_byte, None), PayloadDropRule::TrailingBytes),
            ((truncated.to_vec(), None), PayloadDropRule::Malformed),
            (
                (with_another_version, None),
                PayloadDropRule::UnsupportedVersion,
            ),
            (
                (presence_with_a_relay_url_past_the_cap(), None),
                PayloadDropRule::RelayUrlTooLong,
            ),
            (
                (presence_with_one_relay_url_past_the_count_cap(), None),
                PayloadDropRule::AddrOverCap,
            ),
            (
                (
                    seal_payload(
                        &other_network(),
                        &secret_key(REPORTED_CARD_SEED),
                        unsealed_presence(),
                    )
                    .unwrap(),
                    presence_facts,
                ),
                PayloadDropRule::MacMismatch,
            ),
            (
                (forged_by(FOREIGN_SEED, unsealed_presence()), presence_facts),
                PayloadDropRule::SignatureMismatch,
            ),
            (
                infrastructure(
                    HOST_RELAY,
                    &[HOST_RELAY],
                    host_certificate(IMPOSTOR_OWNER_SEED, HOST_SEED),
                ),
                PayloadDropRule::HostNotCertified,
            ),
            (
                infrastructure(PLAIN_HTTP_RELAY, &[PLAIN_HTTP_RELAY], certified),
                PayloadDropRule::HostRelayRefused,
            ),
            (
                infrastructure(HOST_RELAY, &[OTHER_RELAY], certified),
                PayloadDropRule::AddrRelaysNotTheHostRelay,
            ),
            (
                (
                    sealed_presence_with_public(NOT_A_JSON_MAPPING.to_vec()),
                    Some(presence_with_public(NOT_A_JSON_MAPPING.to_vec()).facts()),
                ),
                PayloadDropRule::PublicNotAdmitted,
            ),
        ];

        for ((bytes, facts), rule) in cases {
            assert_eq!(
                refused_by_the_payload_layer(&bytes),
                PayloadRefusal { facts, rule },
                "{rule:?}"
            );
        }
    }

    /// Observability decision 9: a re-encoding that fails is named unencodable, a failure no received bytes reach, since every structure that decodes encodes again.
    #[test]
    fn observability_decision_9_the_unencodable_opening_failure_drops_under_the_unencodable_rule() {
        assert_eq!(
            OpeningFailure::Encode(EncodeError::Unencodable(
                postcard::Error::SerializeBufferFull
            ))
            .drop_rule(),
            PayloadDropRule::Unencodable
        );
    }

    /// Observability decision 9: a re-encoding past the wire limit is named past the wire limit.
    #[test]
    fn observability_decision_9_a_re_encoding_past_the_wire_limit_is_named_past_the_wire_limit() {
        for case in 0..DROP_RULE_CASES {
            let bytes = SPEC_WIRE_LIMIT_BYTES.saturating_add(1).saturating_add(
                usize::try_from(Draws::seeded(case).below(NonZeroU64::from(NonZeroU32::MAX)))
                    .unwrap(),
            );
            assert_eq!(
                OpeningFailure::Encode(EncodeError::PastWireLimit { bytes }).drop_rule(),
                PayloadDropRule::PastWireLimit,
                "{bytes}"
            );
        }
    }

    const DROP_RULE_CASES: u64 = 16;
    const DEFAULT_PORT_HOST_RELAY: &str = "https://relay.example:443";

    fn host_relay_of_bytes(length: usize) -> String {
        relay_padded_to(&format!("{HOST_RELAY}/"), length)
    }

    fn sealed_infrastructure_of(relay: &str) -> Vec<u8> {
        let payload = certified_infrastructure(relay, &[relay]);
        seal_payload(&keys(), &secret_key(HOST_SEED), payload).unwrap()
    }

    fn with_every_relay_url_one_byte_longer(sealed: &[u8], url: &str) -> Vec<u8> {
        let prefixed = [LENGTH_128_VARINT.as_slice(), url.as_bytes()].concat();
        let longer = [
            LENGTH_129_VARINT.as_slice(),
            url.as_bytes(),
            &[RELAY_PADDING],
        ]
        .concat();
        let mut rewritten = Vec::new();
        let mut rest = sealed;
        while let Some(at) = rest
            .windows(prefixed.len())
            .position(|window| window == prefixed)
        {
            let (before, from_the_url) = rest.split_at(at);
            rewritten.extend_from_slice(before);
            rewritten.extend_from_slice(&longer);
            rest = from_the_url.strip_prefix(prefixed.as_slice()).unwrap();
        }
        rewritten.extend_from_slice(rest);
        rewritten
    }

    /// Spec 3.7: an Infrastructure record whose relay URL is exactly 128 bytes is accepted.
    #[test]
    fn spec_3_7_infrastructure_with_a_relay_url_at_the_cap_is_accepted() {
        let relay = host_relay_of_bytes(SPEC_RELAY_URL_CAP_BYTES);

        assert_eq!(
            opened_or_rule(&sealed_infrastructure_of(&relay)).map(|_| ()),
            Ok(())
        );
    }

    /// Spec 3.7: an Infrastructure record whose relay URL is one byte past 128 is dropped for its length.
    #[test]
    fn spec_3_7_infrastructure_with_a_relay_url_past_the_cap_is_dropped() {
        let relay = host_relay_of_bytes(SPEC_RELAY_URL_CAP_BYTES);
        let past_the_cap =
            with_every_relay_url_one_byte_longer(&sealed_infrastructure_of(&relay), &relay);

        assert_eq!(
            opened_or_rule(&past_the_cap),
            Err(PayloadDropRule::RelayUrlTooLong)
        );
    }

    /// Spec 3.7: an Infrastructure addr that spells the host's relay with its default port is accepted.
    #[test]
    fn spec_3_7_infrastructure_addr_spelling_the_relay_with_its_default_port_is_accepted() {
        let payload = certified_infrastructure(HOST_RELAY, &[DEFAULT_PORT_HOST_RELAY]);
        let sealed = seal_payload(&keys(), &secret_key(HOST_SEED), payload).unwrap();

        assert_eq!(opened_or_rule(&sealed).map(|_| ()), Ok(()));
    }

    /// Spec 3.4: a payload whose signer key is no point of the curve is dropped for its signature.
    #[test]
    fn spec_3_4_payload_whose_signer_key_is_off_the_curve_is_dropped() {
        let off_the_curve = (0..=u8::MAX)
            .map(|byte| wire::WirePublicKey::from_bytes([byte; KEY_LEN]))
            .find(|bytes| PublicKey::from_bytes(bytes.as_bytes()).is_err())
            .unwrap();
        let Payload::Departure(departure) = unsealed_departure(REPORTED_CARD_SEED) else {
            panic!("a departure was built");
        };
        let departure = Payload::Departure(Departure {
            card: off_the_curve,
            ..departure
        });
        let sealed = forged_by(FOREIGN_SEED, departure);

        assert_eq!(
            opened_or_rule(&sealed),
            Err(PayloadDropRule::SignatureMismatch)
        );
    }
}
