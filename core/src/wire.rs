//! The postcard wire structures of spec 3.6, 3.7 and 3.13, with their encoding under the wire limit.

use std::fmt;
use std::net::{IpAddr, SocketAddr};

use serde::de::{self, SeqAccess, Visitor};
use serde::ser::SerializeTuple;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::crypto::{HostKeySeed, Mac, NetworkSecret};

pub const WIRE_LIMIT_BYTES: usize = 1_114_112;
pub const MESSAGE_BODY_LIMIT_BYTES: usize = 1_048_576;
const PROTOCOL_VERSION: u8 = 1;
const MAX_RELAY_URLS_PER_ADDR: usize = 4;
pub(crate) const MAX_DIRECT_ADDRS_PER_ADDR: usize = 8;
pub(crate) const MAX_RELAY_URL_BYTES: usize = 128;
const SIGNATURE_BYTES: usize = 64;
const PROBE_NONCE_BYTES: usize = 16;
const MESSAGE_ID_BYTES: usize = 16;
const PUBLIC_KEY_BYTES: usize = 32;

pub type Nonce = [u8; PROBE_NONCE_BYTES];
pub type MessageId = [u8; MESSAGE_ID_BYTES];

/// The text a message id takes in the inbox, in a send result and in the events file.
pub(crate) fn message_id_text(id: MessageId) -> String {
    uuid::Uuid::from_bytes(id).to_string()
}

/// The bytes of a card, host or owner key as they cross the wire, not yet judged a point of the curve.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct WirePublicKey([u8; PUBLIC_KEY_BYTES]);

impl WirePublicKey {
    /// The key made of exactly these bytes.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; PUBLIC_KEY_BYTES]) -> Self {
        Self(bytes)
    }

    /// The key's bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; PUBLIC_KEY_BYTES] {
        &self.0
    }
}

impl From<iroh::PublicKey> for WirePublicKey {
    fn from(key: iroh::PublicKey) -> Self {
        Self(*key.as_bytes())
    }
}

/// Writes the text that names a structure of this many bytes as past the wire limit.
fn write_past_wire_limit(formatter: &mut fmt::Formatter<'_>, bytes: usize) -> fmt::Result {
    write!(
        formatter,
        "a wire structure of {bytes} bytes is past the wire limit of {WIRE_LIMIT_BYTES} bytes"
    )
}

/// A wire structure that failed to encode, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EncodeError {
    PastWireLimit { bytes: usize },
    Unencodable(postcard::Error),
}

impl fmt::Display for EncodeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PastWireLimit { bytes } => write_past_wire_limit(formatter, *bytes),
            Self::Unencodable(source) => {
                write!(formatter, "the structure does not encode: {source}")
            }
        }
    }
}

impl std::error::Error for EncodeError {}

/// A wire structure that failed to decode, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodecError {
    PastWireLimit { bytes: usize },
    TrailingBytes,
    Malformed(postcard::Error),
    UnsupportedVersion { found: u8 },
    RelayUrlTooLong { bytes: usize },
    AddrOverCap,
}

impl fmt::Display for CodecError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PastWireLimit { bytes } => write_past_wire_limit(formatter, *bytes),
            Self::TrailingBytes => {
                formatter.write_str("bytes follow the end of the wire structure")
            }
            Self::Malformed(source) => {
                write!(formatter, "the bytes are not a wire structure: {source}")
            }
            Self::UnsupportedVersion { found } => write!(
                formatter,
                "wire version {found} is not the supported version {PROTOCOL_VERSION}"
            ),
            Self::RelayUrlTooLong { bytes } => write!(
                formatter,
                "a relay URL of {bytes} bytes is past the cap of {MAX_RELAY_URL_BYTES} bytes"
            ),
            Self::AddrOverCap => write!(
                formatter,
                "an address carries more than {MAX_RELAY_URLS_PER_ADDR} relay URLs or {MAX_DIRECT_ADDRS_PER_ADDR} direct addresses"
            ),
        }
    }
}

impl std::error::Error for CodecError {}

mod checked {
    use serde::de::DeserializeOwned;

    use super::CodecError;

    /// A wire structure built from its decoded raw form only once the caps of the spec hold.
    pub trait Checked: Sized {
        /// The shape postcard decodes before the checks.
        type Raw: DeserializeOwned;

        /// Builds the structure from its raw form, refusing a raw form that breaks a cap.
        fn check(raw: Self::Raw) -> Result<Self, CodecError>;
    }
}

use checked::Checked;

macro_rules! checked_as_decoded {
    ($($plain:ty),+) => {
        $(
            impl Checked for $plain {
                type Raw = Self;

                fn check(raw: Self) -> Result<Self, CodecError> {
                    Ok(raw)
                }
            }
        )+
    };
}

checked_as_decoded!(
    bool,
    u64,
    String,
    Option<String>,
    Vec<u8>,
    Mac,
    NetworkSecret,
    HostKeySeed,
    WirePublicKey,
    Nonce
);

impl<T: Checked> Checked for Vec<T> {
    type Raw = Vec<T::Raw>;

    fn check(raw: Self::Raw) -> Result<Self, CodecError> {
        raw.into_iter().map(T::check).collect()
    }
}

/// The version field every top-level structure opens with; only the supported protocol version is accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Version(u8);

impl Version {
    pub const CURRENT: Self = Self(PROTOCOL_VERSION);
}

impl Checked for Version {
    type Raw = u8;

    fn check(raw: u8) -> Result<Self, CodecError> {
        if raw == PROTOCOL_VERSION {
            Ok(Self::CURRENT)
        } else {
            Err(CodecError::UnsupportedVersion { found: raw })
        }
    }
}

/// A signature, encoded as its bytes with no length prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignatureBytes(pub [u8; SIGNATURE_BYTES]);

impl Serialize for SignatureBytes {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut tuple = serializer.serialize_tuple(SIGNATURE_BYTES)?;
        for byte in &self.0 {
            tuple.serialize_element(byte)?;
        }
        tuple.end()
    }
}

/// Reads a signature written as a tuple of its bytes.
struct SignatureVisitor;

impl<'de> Visitor<'de> for SignatureVisitor {
    type Value = SignatureBytes;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{SIGNATURE_BYTES} signature bytes")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut sequence: A) -> Result<SignatureBytes, A::Error> {
        let mut bytes = [0; SIGNATURE_BYTES];
        for byte in &mut bytes {
            *byte = sequence
                .next_element()?
                .ok_or_else(|| de::Error::custom("signature shorter than its fixed length"))?;
        }
        Ok(SignatureBytes(bytes))
    }
}

impl<'de> Deserialize<'de> for SignatureBytes {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_tuple(SIGNATURE_BYTES, SignatureVisitor)
    }
}

checked_as_decoded!(SignatureBytes);

/// A relay URL within the relay URL length cap.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct WireRelayUrl(String);

impl WireRelayUrl {
    /// The URL text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for WireRelayUrl {
    type Error = CodecError;

    fn try_from(url: String) -> Result<Self, CodecError> {
        if url.len() > MAX_RELAY_URL_BYTES {
            return Err(CodecError::RelayUrlTooLong { bytes: url.len() });
        }
        Ok(Self(url))
    }
}

impl Checked for WireRelayUrl {
    type Raw = String;

    fn check(raw: String) -> Result<Self, CodecError> {
        Self::try_from(raw)
    }
}

/// The relay URLs and direct socket addresses of an endpoint, within the caps of spec 3.6, ordered by the relay URLs first.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Addr {
    relays: Vec<WireRelayUrl>,
    direct: Vec<SocketAddr>,
}

mod addr_shape {
    use std::net::SocketAddr;

    use serde::Deserialize;

    /// The address shape postcard decodes before its caps are checked.
    #[derive(Deserialize)]
    pub struct RawAddr {
        pub relays: Vec<String>,
        pub direct: Vec<SocketAddr>,
    }
}

use addr_shape::RawAddr;

impl Checked for Addr {
    type Raw = RawAddr;

    fn check(raw: RawAddr) -> Result<Self, CodecError> {
        if raw.relays.len() > MAX_RELAY_URLS_PER_ADDR
            || raw.direct.len() > MAX_DIRECT_ADDRS_PER_ADDR
        {
            return Err(CodecError::AddrOverCap);
        }
        Ok(Self {
            relays: raw
                .relays
                .into_iter()
                .map(WireRelayUrl::try_from)
                .collect::<Result<_, _>>()?,
            direct: raw.direct,
        })
    }
}

/// Whether the address is an IPv6 link-local unicast address.
pub(crate) const fn is_link_local_v6(address: &SocketAddr) -> bool {
    match address.ip() {
        IpAddr::V4(_) => false,
        IpAddr::V6(ip) => ip.is_unicast_link_local(),
    }
}

impl Addr {
    /// Carries the first reported relay URLs and direct addresses that fit the caps, leaving out overlong relay URLs and `fe80::/10` addresses.
    pub fn from_endpoint_report(
        relays: impl IntoIterator<Item = String>,
        direct: impl IntoIterator<Item = SocketAddr>,
    ) -> Self {
        Self {
            relays: relays
                .into_iter()
                .filter_map(|url| WireRelayUrl::try_from(url).ok())
                .take(MAX_RELAY_URLS_PER_ADDR)
                .collect(),
            direct: direct
                .into_iter()
                .filter(|address| !is_link_local_v6(address))
                .take(MAX_DIRECT_ADDRS_PER_ADDR)
                .collect(),
        }
    }

    /// The relay URLs, within the relay URL count cap.
    #[must_use]
    pub fn relays(&self) -> &[WireRelayUrl] {
        &self.relays
    }

    /// The direct socket addresses, within the direct address count cap.
    #[must_use]
    pub fn direct(&self) -> &[SocketAddr] {
        &self.direct
    }
}

macro_rules! wire_enum {
    (pub enum $name:ident = $raw:ident in $shape:ident { $($variant:ident($inner:ident) as $tag:ident),+ $(,)? }) => {
        #[derive(Debug, Clone, PartialEq, Eq, Serialize)]
        pub enum $name {
            $($variant($inner)),+
        }

        mod $shape {
            use serde::Deserialize;

            use super::{Checked, $($inner),+};

            #[derive(Deserialize)]
            pub enum $raw {
                $($tag(<$inner as Checked>::Raw)),+
            }
        }

        use $shape::$raw;

        impl Checked for $name {
            type Raw = $raw;

            fn check(raw: $raw) -> Result<Self, CodecError> {
                match raw {
                    $($raw::$tag(inner) => Ok(Self::$variant(<$inner as Checked>::check(inner)?)),)+
                }
            }
        }
    };
}

macro_rules! wire_struct_deriving {
    (#[derive($($derived:ident),+)] $(#[$meta:meta])* pub struct $name:ident { $(pub $field:ident: $type:ty),+ $(,)? }) => {
        #[derive($($derived),+)]
        $(#[$meta])*
        pub struct $name {
            $(pub $field: $type),+
        }

        impl Checked for $name {
            type Raw = ($(<$type as Checked>::Raw,)+);

            fn check(raw: Self::Raw) -> Result<Self, CodecError> {
                let ($($field,)+) = raw;
                Ok(Self {
                    $($field: <$type as Checked>::check($field)?),+
                })
            }
        }
    };
}

macro_rules! wire_struct {
    ($(#[$meta:meta])* pub struct $name:ident { $(pub $field:ident: $type:ty),+ $(,)? }) => {
        wire_struct_deriving! {
            #[derive(Debug, Clone, PartialEq, Eq, Serialize)]
            $(#[$meta])*
            pub struct $name { $(pub $field: $type),+ }
        }
    };
}

wire_enum! {
    pub enum Request = RawRequest in request_shape {
        Message(Message) as First,
        Probe(Probe) as Second,
        Introduce(Introduce) as Third,
        File(SentFile) as Fourth,
    }
}

wire_struct! {
    /// A message to a card, carried in a direct request.
    pub struct Message {
        pub v: Version,
        pub id: MessageId,
        pub to: WirePublicKey,
        pub handle: String,
        pub attached: bool,
        pub sent_at: u64,
        pub body: String,
        pub mac: Mac,
    }
}

wire_struct! {
    /// A file to a card, carried in a direct request, with what a message carries beside its body.
    pub struct SentFile {
        pub v: Version,
        pub id: MessageId,
        pub to: WirePublicKey,
        pub handle: String,
        pub attached: bool,
        pub sent_at: u64,
        pub name: String,
        pub contents: Vec<u8>,
        pub mac: Mac,
    }
}

wire_struct! {
    /// A request that asks whether a process answers.
    pub struct Probe {
        pub v: Version,
        pub nonce: Nonce,
        pub mac: Mac,
    }
}

wire_struct! {
    /// A request that tells a card who the sender is and where to reach it.
    pub struct Introduce {
        pub v: Version,
        pub handle: Option<String>,
        pub public: Vec<u8>,
        pub attached: bool,
        pub addr: Addr,
        pub mac: Mac,
    }
}

wire_enum! {
    pub enum Response = RawResponse in response_shape {
        MessageAck(MessageAck) as First,
        ProbeAck(ProbeAck) as Second,
        IntroduceAck(IntroduceAck) as Third,
    }
}

wire_struct! {
    /// The answer to a message or a file: whether it was accepted and, when not, why.
    pub struct MessageAck {
        pub v: Version,
        pub id: MessageId,
        pub accepted: bool,
        pub attached: bool,
        pub reason: Option<String>,
    }
}

wire_struct! {
    /// The answer to a probe, echoing its nonce.
    pub struct ProbeAck {
        pub v: Version,
        pub nonce: Nonce,
        pub attached: bool,
        pub mac: Mac,
    }
}

wire_struct! {
    /// The answer to an Introduce, carrying the answerer's own introduction.
    pub struct IntroduceAck {
        pub v: Version,
        pub handle: Option<String>,
        pub public: Vec<u8>,
        pub attached: bool,
        pub addr: Addr,
        pub mac: Mac,
    }
}

impl From<Introduce> for IntroduceAck {
    fn from(introduction: Introduce) -> Self {
        Self {
            v: introduction.v,
            handle: introduction.handle,
            public: introduction.public,
            attached: introduction.attached,
            addr: introduction.addr,
            mac: introduction.mac,
        }
    }
}

wire_enum! {
    pub enum Payload = RawPayload in payload_shape {
        Presence(Presence) as First,
        Departure(Departure) as Second,
        Unreachable(Unreachable) as Third,
        Infrastructure(Infrastructure) as Fourth,
        PresenceRequest(PresenceRequest) as Fifth,
    }
}

wire_struct! {
    /// A signed gossip announcement that a card is present at an address.
    pub struct Presence {
        pub v: Version,
        pub card: WirePublicKey,
        pub handle: String,
        pub public: Vec<u8>,
        pub attached: bool,
        pub addr: Addr,
        pub seq: u64,
        pub mac: Mac,
        pub sig: SignatureBytes,
    }
}

wire_struct! {
    /// A signed gossip announcement that a card is leaving.
    pub struct Departure {
        pub v: Version,
        pub card: WirePublicKey,
        pub seq: u64,
        pub mac: Mac,
        pub sig: SignatureBytes,
    }
}

wire_struct! {
    /// A signed gossip report that a reporter cannot reach a card.
    pub struct Unreachable {
        pub v: Version,
        pub card: WirePublicKey,
        pub reporter: WirePublicKey,
        pub ts: u64,
        pub mac: Mac,
        pub sig: SignatureBytes,
    }
}

wire_struct! {
    /// A signed gossip record of a host the owner certified and of its relay.
    pub struct Infrastructure {
        pub v: Version,
        pub host: WirePublicKey,
        pub relay: WireRelayUrl,
        pub addr: Addr,
        pub ts: u64,
        pub cert: SignatureBytes,
        pub mac: Mac,
        pub sig: SignatureBytes,
    }
}

wire_struct! {
    /// A signed gossip request that a card announce its presence.
    pub struct PresenceRequest {
        pub v: Version,
        pub requester: WirePublicKey,
        pub seq: u64,
        pub mac: Mac,
        pub sig: SignatureBytes,
    }
}

wire_struct! {
    /// A host's key and relay as an invitation names them.
    pub struct HostAddr {
        pub v: Version,
        pub id: WirePublicKey,
        pub relay: WireRelayUrl,
    }
}

wire_struct_deriving! {
    #[derive(Debug, Clone, PartialEq, Eq, Serialize)]
    /// What a network's owner hands a joiner: the network, its secret, the owner and the hosts.
    pub struct Invitation {
        pub v: Version,
        pub network: String,
        pub secret: NetworkSecret,
        pub owner: WirePublicKey,
        pub hosts: Vec<HostAddr>,
    }
}

wire_struct! {
    /// What the setup line hands the machine that is to be a host: the network, its other hosts, and this host's domain, key and certificate.
    pub struct HostSetup {
        pub v: Version,
        pub network: String,
        pub secret: NetworkSecret,
        pub owner: WirePublicKey,
        pub hosts: Vec<HostAddr>,
        pub domain: String,
        pub key: HostKeySeed,
        pub certificate: SignatureBytes,
    }
}

impl Wire for HostSetup {}

/// A top-level wire structure: one that crosses the network as a whole.
pub trait Wire: Serialize + Checked {}

impl Wire for Request {}
impl Wire for Response {}
impl Wire for Payload {}
impl Wire for HostAddr {}
impl Wire for Invitation {}

/// Encodes a wire structure as postcard bytes, refusing one past the wire limit.
///
/// # Errors
///
/// Returns [`EncodeError::PastWireLimit`] for a structure past the wire limit and [`EncodeError::Unencodable`] for one postcard cannot write.
pub fn encode<T: Wire>(structure: &T) -> Result<Vec<u8>, EncodeError> {
    let bytes = postcard::to_allocvec(structure).map_err(EncodeError::Unencodable)?;
    if is_past_wire_limit(bytes.len()) {
        return Err(EncodeError::PastWireLimit { bytes: bytes.len() });
    }
    Ok(bytes)
}

/// Decodes a wire structure from exactly the given bytes, refusing bytes past the wire limit.
///
/// # Errors
///
/// Returns [`CodecError`] for bytes past the wire limit, with trailing bytes, malformed, of an unsupported version, or past a cap of the spec.
pub fn decode<T: Wire>(bytes: &[u8]) -> Result<T, CodecError> {
    if is_past_wire_limit(bytes.len()) {
        return Err(CodecError::PastWireLimit { bytes: bytes.len() });
    }
    let (raw, remainder) = postcard::take_from_bytes(bytes).map_err(CodecError::Malformed)?;
    if !remainder.is_empty() {
        return Err(CodecError::TrailingBytes);
    }
    T::check(raw)
}

/// Whether a structure of this many bytes is past the wire limit.
const fn is_past_wire_limit(bytes: usize) -> bool {
    bytes > WIRE_LIMIT_BYTES
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv6Addr};
    use std::num::{NonZeroU64, NonZeroUsize};

    use super::*;
    use crate::crypto::{KEY_LEN, MAC_LEN};
    use crate::public_mapping::tests::SPEC_PUBLIC_CAP_BYTES;
    use crate::seeded_draws::Draws;
    use crate::shown_card::tests::largest_card_as_it_travels;

    const GOSSIP_FRAME_BYTES: usize = 4096;
    const GOSSIP_LAYER_OVERHEAD_BYTES: usize = 38;
    const SPEC_LARGEST_PRESENCE_BYTES: usize = 3951;
    const HANDLE_CAP_CHARACTERS: usize = 53;
    const HIGH_PORT: u16 = 65535;
    const ROUND_TRIP_CASES: u64 = 200;
    const LONG_BODY_EXTRA_LENGTH_PREFIX_BYTES: usize = 2;
    const UNSUPPORTED_VERSION: u8 = 2;
    const SHORT_RELAY_BYTES: usize = 8;
    const DISTINCT_SHORT_RELAY_LENGTHS: [usize; 4] = [10, 20, 30, 40];
    const SPEC_REQUEST_VARIANT_INDICES: [u8; 3] = [0, 1, 2];
    const REQUEST_PROBE_INDEX: u8 = SPEC_REQUEST_VARIANT_INDICES[1];
    const REQUEST_INTRODUCE_INDEX: u8 = SPEC_REQUEST_VARIANT_INDICES[2];
    const FILE_REQUEST_INDEX: u8 = 3;
    const SPEC_RESPONSE_VARIANT_INDICES: [u8; 3] = [0, 1, 2];
    const RESPONSE_INTRODUCE_ACK_INDEX: u8 = SPEC_RESPONSE_VARIANT_INDICES[2];
    const SPEC_PAYLOAD_VARIANT_INDICES: [u8; 5] = [0, 1, 2, 3, 4];
    const PAYLOAD_UNREACHABLE_INDEX: u8 = SPEC_PAYLOAD_VARIANT_INDICES[2];
    const PAYLOAD_INFRASTRUCTURE_INDEX: u8 = SPEC_PAYLOAD_VARIANT_INDICES[3];
    const PAYLOAD_PRESENCE_REQUEST_INDEX: u8 = SPEC_PAYLOAD_VARIANT_INDICES[4];
    const SPEC_WIRE_LIMIT_BYTES: usize = 1_114_112;
    const VARIANT_TAG_BYTES: usize = 1;
    const VERSION_BYTES: usize = 1;
    const ZERO_VARINT_BYTES: usize = 1;
    const DEPARTURE_WITH_ZERO_SEQ_ENCODED_BYTES: usize = VARIANT_TAG_BYTES
        + VERSION_BYTES
        + PUBLIC_KEY_BYTES
        + ZERO_VARINT_BYTES
        + MAC_LEN
        + SIGNATURE_BYTES;
    const FLAG_VALUES: NonZeroUsize = NonZeroUsize::new(2).unwrap();
    const ROUND_TRIP_BODY_CAP_CHARACTERS: usize = 200;
    const ROUND_TRIP_PUBLIC_CAP_BYTES: usize = 300;
    const ROUND_TRIP_HOSTS_CAP: NonZeroUsize = NonZeroUsize::new(4).unwrap();
    const ROUND_TRIP_NETWORK_NAME_CAP_CHARACTERS: usize = 40;
    const LINK_LOCAL_FIRST_SEGMENT: u16 = 0xfe80;
    const LINK_LOCAL_LAST_SEGMENT: u16 = 0xfebf;
    const ABOVE_LINK_LOCAL_SEGMENT: u16 = 0xfec0;
    const BELOW_LINK_LOCAL_SEGMENT: u16 = 0xfe7f;

    fn relay_of_bytes(length: usize) -> String {
        format!("{:x<length$}", "https://")
    }

    fn global_v6(index: u16) -> SocketAddr {
        SocketAddr::new(
            IpAddr::V6(Ipv6Addr::new(
                0x2001, 0xdb8, index, index, index, index, index, index,
            )),
            HIGH_PORT,
        )
    }

    fn largest_presence() -> Payload {
        largest_presence_showing(vec![0xCD; SPEC_PUBLIC_CAP_BYTES])
    }

    /// The largest Presence that shows the public mapping.
    fn largest_presence_showing(public: Vec<u8>) -> Payload {
        Payload::Presence(Presence {
            v: Version::CURRENT,
            card: key_of(0xAB),
            handle: "h".repeat(HANDLE_CAP_CHARACTERS),
            public,
            attached: true,
            addr: Addr::from_endpoint_report(
                (0..MAX_RELAY_URLS_PER_ADDR).map(|_| relay_of_bytes(MAX_RELAY_URL_BYTES)),
                (0..).take(MAX_DIRECT_ADDRS_PER_ADDR).map(global_v6),
            ),
            seq: u64::MAX,
            mac: mac_of(0xEF),
            sig: SignatureBytes([0x12; SIGNATURE_BYTES]),
        })
    }

    #[test]
    fn test_17_largest_presence_encodes_to_3951_bytes_within_the_gossip_frame() {
        let encoded = encode(&largest_presence()).unwrap();

        assert_eq!(encoded.len(), SPEC_LARGEST_PRESENCE_BYTES);
        assert!(encoded.len() <= GOSSIP_FRAME_BYTES - GOSSIP_LAYER_OVERHEAD_BYTES);
    }

    #[test]
    fn test_17_the_largest_presence_that_shows_a_card_encodes_to_3951_bytes_within_the_gossip_frame()
     {
        let encoded = encode(&largest_presence_showing(largest_card_as_it_travels())).unwrap();

        assert_eq!(encoded.len(), SPEC_LARGEST_PRESENCE_BYTES);
        assert!(encoded.len() <= GOSSIP_FRAME_BYTES - GOSSIP_LAYER_OVERHEAD_BYTES);
    }

    fn link_local_v6(first_segment: u16) -> SocketAddr {
        SocketAddr::new(
            IpAddr::V6(Ipv6Addr::new(first_segment, 0, 0, 0, 0, 0, 0, 1)),
            HIGH_PORT,
        )
    }

    fn probe_request() -> Request {
        Request::Probe(Probe {
            v: Version::CURRENT,
            nonce: [7; PROBE_NONCE_BYTES],
            mac: mac_of(9),
        })
    }

    fn introduce_with_addr(addr: Addr) -> Request {
        Request::Introduce(Introduce {
            v: Version::CURRENT,
            handle: None,
            public: Vec::new(),
            attached: false,
            addr,
            mac: mac_of(3),
        })
    }

    #[test]
    fn spec_3_6_an_introduce_ack_carries_every_field_of_the_introduce_it_answers() {
        for attached in [false, true] {
            let introduce = Introduce {
                v: Version::CURRENT,
                handle: Some("answerer".to_owned()),
                public: vec![5, 6, 7],
                attached,
                addr: Addr::from_endpoint_report(
                    [relay_of_bytes(SHORT_RELAY_BYTES)],
                    [global_v6(4)],
                ),
                mac: mac_of(3),
            };

            let acknowledgement = IntroduceAck::from(introduce.clone());

            assert_eq!(acknowledgement.v, introduce.v);
            assert_eq!(acknowledgement.handle, introduce.handle);
            assert_eq!(acknowledgement.public, introduce.public);
            assert_eq!(acknowledgement.attached, attached);
            assert_eq!(acknowledgement.addr, introduce.addr);
            assert_eq!(acknowledgement.mac, introduce.mac);
        }
    }

    fn departure() -> Departure {
        Departure {
            v: Version::CURRENT,
            card: key_of(0xAA),
            seq: 0,
            mac: mac_of(0xBB),
            sig: SignatureBytes([0xCC; SIGNATURE_BYTES]),
        }
    }

    #[test]
    fn spec_3_6_sender_keeps_the_first_four_fitting_relays_and_never_an_overlong_one() {
        let reported = [
            relay_of_bytes(MAX_RELAY_URL_BYTES),
            relay_of_bytes(MAX_RELAY_URL_BYTES + 1),
            relay_of_bytes(DISTINCT_SHORT_RELAY_LENGTHS[0]),
            relay_of_bytes(DISTINCT_SHORT_RELAY_LENGTHS[1]),
            relay_of_bytes(DISTINCT_SHORT_RELAY_LENGTHS[2]),
            relay_of_bytes(DISTINCT_SHORT_RELAY_LENGTHS[3]),
        ];

        let addr = Addr::from_endpoint_report(reported.clone(), []);

        let kept: Vec<&str> = addr.relays().iter().map(WireRelayUrl::as_str).collect();
        assert_eq!(
            kept,
            [
                reported[0].as_str(),
                reported[2].as_str(),
                reported[3].as_str(),
                reported[4].as_str()
            ]
        );
    }

    #[test]
    fn spec_3_6_sender_leaves_link_local_out_and_keeps_the_first_eight_others() {
        let link_local = [LINK_LOCAL_FIRST_SEGMENT, LINK_LOCAL_LAST_SEGMENT].map(link_local_v6);
        let outside_the_prefix =
            [ABOVE_LINK_LOCAL_SEGMENT, BELOW_LINK_LOCAL_SEGMENT].map(link_local_v6);
        let reported: Vec<SocketAddr> = link_local
            .into_iter()
            .chain(outside_the_prefix)
            .chain((0..).take(MAX_DIRECT_ADDRS_PER_ADDR).map(global_v6))
            .collect();

        let addr = Addr::from_endpoint_report([], reported.clone());

        let expected: Vec<SocketAddr> = reported
            .into_iter()
            .skip(link_local.len())
            .take(MAX_DIRECT_ADDRS_PER_ADDR)
            .collect();
        assert_eq!(addr.direct(), expected);
    }

    #[test]
    fn spec_3_6_receiver_drops_a_structure_whose_addr_has_five_relay_urls() {
        let over_cap = Addr {
            relays: (0..=MAX_RELAY_URLS_PER_ADDR)
                .map(|_| WireRelayUrl(relay_of_bytes(SHORT_RELAY_BYTES)))
                .collect(),
            direct: Vec::new(),
        };

        let outcome = decode::<Request>(&encode(&introduce_with_addr(over_cap)).unwrap());

        assert_eq!(outcome, Err(CodecError::AddrOverCap));
    }

    #[test]
    fn spec_3_6_receiver_drops_a_structure_whose_addr_has_nine_direct_addresses() {
        let over_cap = Addr {
            relays: Vec::new(),
            direct: (0..)
                .take(MAX_DIRECT_ADDRS_PER_ADDR + 1)
                .map(global_v6)
                .collect(),
        };

        let outcome = decode::<Request>(&encode(&introduce_with_addr(over_cap)).unwrap());

        assert_eq!(outcome, Err(CodecError::AddrOverCap));
    }

    #[test]
    fn spec_3_6_receiver_drops_a_structure_with_a_relay_url_of_129_bytes() {
        let over_cap = Addr {
            relays: vec![WireRelayUrl(relay_of_bytes(MAX_RELAY_URL_BYTES + 1))],
            direct: Vec::new(),
        };

        let outcome = decode::<Request>(&encode(&introduce_with_addr(over_cap)).unwrap());

        assert_eq!(
            outcome,
            Err(CodecError::RelayUrlTooLong {
                bytes: MAX_RELAY_URL_BYTES + 1
            })
        );
    }

    #[test]
    fn spec_3_13_host_addr_relay_of_129_bytes_does_not_decode() {
        let oversized = HostAddr {
            v: Version::CURRENT,
            id: key_of(1),
            relay: WireRelayUrl(relay_of_bytes(MAX_RELAY_URL_BYTES + 1)),
        };

        assert_eq!(
            decode::<HostAddr>(&encode(&oversized).unwrap()),
            Err(CodecError::RelayUrlTooLong {
                bytes: MAX_RELAY_URL_BYTES + 1
            })
        );
    }

    #[test]
    fn spec_2_wire_encoding_a_host_nested_in_an_invitation_with_version_2_does_not_decode() {
        let invitation = Invitation {
            v: Version::CURRENT,
            network: String::new(),
            secret: secret_of(1),
            owner: key_of(2),
            hosts: vec![HostAddr {
                v: Version(UNSUPPORTED_VERSION),
                id: key_of(3),
                relay: WireRelayUrl(relay_of_bytes(SHORT_RELAY_BYTES)),
            }],
        };

        assert_eq!(
            decode::<Invitation>(&encode(&invitation).unwrap()),
            Err(CodecError::UnsupportedVersion {
                found: UNSUPPORTED_VERSION
            })
        );
    }

    trait NotDeserialize<Marker> {
        fn confirm() {}
    }

    impl<T: ?Sized> NotDeserialize<()> for T {}

    impl<T: serde::de::DeserializeOwned> NotDeserialize<u8> for T {}

    #[test]
    fn spec_3_6_no_deserialize_path_yields_a_version_relay_url_or_addr_outside_the_caps() {
        <Version as NotDeserialize<_>>::confirm();
        <WireRelayUrl as NotDeserialize<_>>::confirm();
        <Addr as NotDeserialize<_>>::confirm();
    }

    #[test]
    fn spec_2_wire_encoding_a_top_level_structure_opens_with_version_1_after_its_variant_index() {
        let encoded = encode(&probe_request()).unwrap();

        assert_eq!(encoded[..2], [REQUEST_PROBE_INDEX, PROTOCOL_VERSION]);
    }

    #[test]
    fn spec_2_wire_encoding_a_version_other_than_1_does_not_decode() {
        let mut encoded = encode(&probe_request()).unwrap();
        encoded[1] = UNSUPPORTED_VERSION;

        assert_eq!(
            decode::<Request>(&encoded),
            Err(CodecError::UnsupportedVersion {
                found: UNSUPPORTED_VERSION
            })
        );
    }

    fn variant_index_of<T: Wire>(structure: &T) -> u8 {
        encode(structure).unwrap()[0]
    }

    #[test]
    fn spec_2_wire_encoding_every_variant_is_indexed_in_the_order_the_spec_lists_it() {
        let seed = &mut Seeded::for_case(0);

        let request_indices = [
            Request::Message(seed.message()),
            Request::Probe(seed.probe()),
            Request::Introduce(seed.introduce()),
        ]
        .map(|request| variant_index_of(&request));
        let response_indices = [
            Response::MessageAck(seed.message_ack()),
            Response::ProbeAck(seed.probe_ack()),
            Response::IntroduceAck(seed.introduce_ack()),
        ]
        .map(|response| variant_index_of(&response));
        let payload_indices = [
            Payload::Presence(seed.presence()),
            Payload::Departure(seed.departure()),
            Payload::Unreachable(seed.unreachable()),
            Payload::Infrastructure(seed.infrastructure()),
            Payload::PresenceRequest(seed.presence_request()),
        ]
        .map(|payload| variant_index_of(&payload));

        assert_eq!(request_indices, SPEC_REQUEST_VARIANT_INDICES);
        assert_eq!(response_indices, SPEC_RESPONSE_VARIANT_INDICES);
        assert_eq!(payload_indices, SPEC_PAYLOAD_VARIANT_INDICES);
    }

    #[test]
    fn spec_2_wire_encoding_fixed_arrays_carry_no_length_prefix() {
        assert_eq!(
            encode(&Payload::Departure(departure())).unwrap().len(),
            DEPARTURE_WITH_ZERO_SEQ_ENCODED_BYTES
        );
    }

    fn message_with_body_of(body_bytes: usize) -> Request {
        Request::Message(Message {
            v: Version::CURRENT,
            id: [0; MESSAGE_ID_BYTES],
            to: key_of(0),
            handle: String::new(),
            attached: false,
            sent_at: 0,
            body: "b".repeat(body_bytes),
            mac: mac_of(0),
        })
    }

    fn message_encoding_to_exactly_the_wire_limit(extra_body_bytes: usize) -> Request {
        let empty_body_encoding_bytes = encode(&message_with_body_of(0)).unwrap().len();
        message_with_body_of(
            SPEC_WIRE_LIMIT_BYTES
                .saturating_sub(empty_body_encoding_bytes)
                .saturating_sub(LONG_BODY_EXTRA_LENGTH_PREFIX_BYTES)
                .saturating_add(extra_body_bytes),
        )
    }

    #[test]
    fn spec_3_14_a_structure_of_exactly_the_wire_limit_encodes_and_decodes() {
        let at_the_limit = message_encoding_to_exactly_the_wire_limit(0);

        let encoded = encode(&at_the_limit).unwrap();

        assert_eq!(encoded.len(), SPEC_WIRE_LIMIT_BYTES);
        assert_eq!(decode::<Request>(&encoded), Ok(at_the_limit));
    }

    #[test]
    fn spec_3_14_a_structure_one_byte_past_the_wire_limit_does_not_encode() {
        let past_the_limit = message_encoding_to_exactly_the_wire_limit(1);

        assert_eq!(
            encode(&past_the_limit),
            Err(EncodeError::PastWireLimit {
                bytes: SPEC_WIRE_LIMIT_BYTES.saturating_add(1)
            })
        );
    }

    #[test]
    fn spec_3_14_bytes_past_the_wire_limit_do_not_decode() {
        let past_the_limit = vec![0; SPEC_WIRE_LIMIT_BYTES + 1];

        assert_eq!(
            decode::<Request>(&past_the_limit),
            Err(CodecError::PastWireLimit {
                bytes: SPEC_WIRE_LIMIT_BYTES + 1
            })
        );
    }

    #[test]
    fn spec_3_14_a_message_with_the_largest_body_round_trips_within_the_wire_limit() {
        let message = Request::Message(Message {
            v: Version::CURRENT,
            id: [1; MESSAGE_ID_BYTES],
            to: key_of(2),
            handle: "h".repeat(HANDLE_CAP_CHARACTERS),
            attached: true,
            sent_at: u64::MAX,
            body: "b".repeat(MESSAGE_BODY_LIMIT_BYTES),
            mac: mac_of(4),
        });

        assert_eq!(decode::<Request>(&encode(&message).unwrap()), Ok(message));
    }

    #[test]
    fn spec_2_wire_encoding_bytes_after_the_structure_do_not_decode() {
        let mut encoded = encode(&probe_request()).unwrap();
        encoded.push(0);

        assert_eq!(decode::<Request>(&encoded), Err(CodecError::TrailingBytes));
    }

    #[test]
    fn spec_2_wire_encoding_truncated_bytes_do_not_decode() {
        let encoded = encode(&largest_presence()).unwrap();

        assert_eq!(
            decode::<Payload>(&encoded[..encoded.len() - 1]),
            Err(CodecError::Malformed(
                postcard::Error::DeserializeUnexpectedEnd
            ))
        );
    }

    const PINNED_MAC_BYTE: u8 = 0xA1;
    const PINNED_KEY_BYTE: u8 = 0xB2;
    const PINNED_SECOND_KEY_BYTE: u8 = 0xB3;
    const PINNED_SECRET_BYTE: u8 = 0xC4;
    const PINNED_NONCE_BYTE: u8 = 0xD5;
    const PINNED_ID_BYTE: u8 = 0xE6;
    const PINNED_SIGNATURE_BYTE: u8 = 0xF7;
    const PINNED_CERTIFICATE_BYTE: u8 = 0xF8;
    const PINNED_SEQ: u8 = 5;
    const NONE_TAG: u8 = 0;
    const EMPTY_SEQUENCE: u8 = 0;
    const EMPTY_ADDR: [u8; 2] = [EMPTY_SEQUENCE, EMPTY_SEQUENCE];
    const FALSE_FLAG: u8 = 0;
    const TRUE_FLAG: u8 = 1;
    const SOME_TAG: u8 = 1;
    const IPV4_VARIANT_TAG: u8 = 0;
    const PINNED_HANDLE: &str = "ab";
    const PINNED_HANDLE_LENGTH: u8 = 2;
    const PINNED_PUBLIC_BYTE: u8 = 0x09;
    const PINNED_REASON: &str = "r";
    const PINNED_RELAYS: [&str; 2] = ["r1", "r2"];
    const PINNED_RELAY_COUNT: u8 = 2;
    const PINNED_RELAY_LENGTH: u8 = 2;
    const PINNED_DIRECT_COUNT: u8 = 2;
    const FIRST_DIRECT_OCTETS: [u8; 4] = [10, 1, 2, 3];
    const SECOND_DIRECT_OCTETS: [u8; 4] = [10, 4, 5, 6];
    const FIRST_DIRECT_PORT: u8 = 7;
    const SECOND_DIRECT_PORT: u8 = 8;

    fn pinned_addr() -> Addr {
        Addr::from_endpoint_report(
            PINNED_RELAYS.map(str::to_owned),
            [
                SocketAddr::from((FIRST_DIRECT_OCTETS, u16::from(FIRST_DIRECT_PORT))),
                SocketAddr::from((SECOND_DIRECT_OCTETS, u16::from(SECOND_DIRECT_PORT))),
            ],
        )
    }

    fn pinned_addr_bytes() -> Vec<u8> {
        let relay = |numeral: u8| [PINNED_RELAY_LENGTH, b'r', numeral];
        let direct =
            |octets: [u8; 4], port: u8| [&[IPV4_VARIANT_TAG][..], &octets, &[port]].concat();
        [
            &[PINNED_RELAY_COUNT][..],
            &relay(b'1'),
            &relay(b'2'),
            &[PINNED_DIRECT_COUNT],
            &direct(FIRST_DIRECT_OCTETS, FIRST_DIRECT_PORT),
            &direct(SECOND_DIRECT_OCTETS, SECOND_DIRECT_PORT),
        ]
        .concat()
    }

    fn mac_of(byte: u8) -> Mac {
        Mac::from_bytes([byte; MAC_LEN])
    }

    fn key_of(byte: u8) -> WirePublicKey {
        WirePublicKey::from_bytes([byte; PUBLIC_KEY_BYTES])
    }

    fn secret_of(byte: u8) -> NetworkSecret {
        NetworkSecret::from_bytes([byte; KEY_LEN])
    }

    fn assert_encodes_as<T: Wire>(structure: &T, expected_parts: &[&[u8]]) {
        assert_eq!(encode(structure).unwrap(), expected_parts.concat());
    }

    #[test]
    fn spec_3_6_message_encodes_its_keys_as_bare_bytes() {
        let message = Request::Message(Message {
            v: Version::CURRENT,
            id: [PINNED_ID_BYTE; MESSAGE_ID_BYTES],
            to: key_of(PINNED_KEY_BYTE),
            handle: "h".to_owned(),
            attached: true,
            sent_at: u64::from(PINNED_SEQ),
            body: "b".to_owned(),
            mac: mac_of(PINNED_MAC_BYTE),
        });

        assert_encodes_as(
            &message,
            &[
                &[0, PROTOCOL_VERSION],
                &[PINNED_ID_BYTE; MESSAGE_ID_BYTES],
                &[PINNED_KEY_BYTE; PUBLIC_KEY_BYTES],
                &[1, b'h', TRUE_FLAG, PINNED_SEQ, 1, b'b'],
                &[PINNED_MAC_BYTE; MAC_LEN],
            ],
        );
    }

    #[test]
    fn spec_3_6_probe_and_probe_ack_encode_their_mac_as_bare_bytes() {
        let probe = Request::Probe(Probe {
            v: Version::CURRENT,
            nonce: [PINNED_NONCE_BYTE; PROBE_NONCE_BYTES],
            mac: mac_of(PINNED_MAC_BYTE),
        });
        let probe_ack = Response::ProbeAck(ProbeAck {
            v: Version::CURRENT,
            nonce: [PINNED_NONCE_BYTE; PROBE_NONCE_BYTES],
            attached: true,
            mac: mac_of(PINNED_MAC_BYTE),
        });

        assert_encodes_as(
            &probe,
            &[
                &[1, PROTOCOL_VERSION],
                &[PINNED_NONCE_BYTE; PROBE_NONCE_BYTES],
                &[PINNED_MAC_BYTE; MAC_LEN],
            ],
        );
        assert_encodes_as(
            &probe_ack,
            &[
                &[1, PROTOCOL_VERSION],
                &[PINNED_NONCE_BYTE; PROBE_NONCE_BYTES],
                &[TRUE_FLAG],
                &[PINNED_MAC_BYTE; MAC_LEN],
            ],
        );
    }

    #[test]
    fn spec_3_6_introduce_and_introduce_ack_encode_their_fields_in_order_and_their_mac_as_bare_bytes()
     {
        let introduce = Request::Introduce(Introduce {
            v: Version::CURRENT,
            handle: Some(PINNED_HANDLE.to_owned()),
            public: vec![PINNED_PUBLIC_BYTE],
            attached: true,
            addr: pinned_addr(),
            mac: mac_of(PINNED_MAC_BYTE),
        });
        let introduce_ack = Response::IntroduceAck(IntroduceAck {
            v: Version::CURRENT,
            handle: Some(PINNED_HANDLE.to_owned()),
            public: vec![PINNED_PUBLIC_BYTE],
            attached: true,
            addr: pinned_addr(),
            mac: mac_of(PINNED_MAC_BYTE),
        });
        let addr = pinned_addr_bytes();
        let body = [
            &[SOME_TAG, PINNED_HANDLE_LENGTH, b'a', b'b'][..],
            &[1, PINNED_PUBLIC_BYTE, TRUE_FLAG],
            &addr,
            &[PINNED_MAC_BYTE; MAC_LEN],
        ];

        assert_encodes_as(
            &introduce,
            &[
                &[REQUEST_INTRODUCE_INDEX, PROTOCOL_VERSION],
                body[0],
                body[1],
                body[2],
                body[3],
            ],
        );
        assert_encodes_as(
            &introduce_ack,
            &[
                &[RESPONSE_INTRODUCE_ACK_INDEX, PROTOCOL_VERSION],
                body[0],
                body[1],
                body[2],
                body[3],
            ],
        );
    }

    #[test]
    fn spec_3_6_message_ack_encodes_its_fields_in_order_and_without_a_mac() {
        let accepted = Response::MessageAck(MessageAck {
            v: Version::CURRENT,
            id: [PINNED_ID_BYTE; MESSAGE_ID_BYTES],
            accepted: true,
            attached: false,
            reason: None,
        });
        let refused = Response::MessageAck(MessageAck {
            v: Version::CURRENT,
            id: [PINNED_ID_BYTE; MESSAGE_ID_BYTES],
            accepted: false,
            attached: true,
            reason: Some(PINNED_REASON.to_owned()),
        });

        assert_encodes_as(
            &accepted,
            &[
                &[0, PROTOCOL_VERSION],
                &[PINNED_ID_BYTE; MESSAGE_ID_BYTES],
                &[TRUE_FLAG, FALSE_FLAG, NONE_TAG],
            ],
        );
        assert_encodes_as(
            &refused,
            &[
                &[0, PROTOCOL_VERSION],
                &[PINNED_ID_BYTE; MESSAGE_ID_BYTES],
                &[FALSE_FLAG, TRUE_FLAG, SOME_TAG, 1, b'r'],
            ],
        );
    }

    #[test]
    fn spec_3_7_presence_and_departure_encode_their_keys_as_bare_bytes() {
        let presence = Payload::Presence(Presence {
            v: Version::CURRENT,
            card: key_of(PINNED_KEY_BYTE),
            handle: "h".to_owned(),
            public: Vec::new(),
            attached: true,
            addr: Addr::from_endpoint_report([], []),
            seq: u64::from(PINNED_SEQ),
            mac: mac_of(PINNED_MAC_BYTE),
            sig: SignatureBytes([PINNED_SIGNATURE_BYTE; SIGNATURE_BYTES]),
        });
        let departure = Payload::Departure(Departure {
            v: Version::CURRENT,
            card: key_of(PINNED_KEY_BYTE),
            seq: u64::from(PINNED_SEQ),
            mac: mac_of(PINNED_MAC_BYTE),
            sig: SignatureBytes([PINNED_SIGNATURE_BYTE; SIGNATURE_BYTES]),
        });

        assert_encodes_as(
            &presence,
            &[
                &[0, PROTOCOL_VERSION],
                &[PINNED_KEY_BYTE; PUBLIC_KEY_BYTES],
                &[1, b'h', EMPTY_SEQUENCE, TRUE_FLAG],
                &EMPTY_ADDR,
                &[PINNED_SEQ],
                &[PINNED_MAC_BYTE; MAC_LEN],
                &[PINNED_SIGNATURE_BYTE; SIGNATURE_BYTES],
            ],
        );
        assert_encodes_as(
            &departure,
            &[
                &[1, PROTOCOL_VERSION],
                &[PINNED_KEY_BYTE; PUBLIC_KEY_BYTES],
                &[PINNED_SEQ],
                &[PINNED_MAC_BYTE; MAC_LEN],
                &[PINNED_SIGNATURE_BYTE; SIGNATURE_BYTES],
            ],
        );
    }

    #[test]
    fn spec_3_7_unreachable_and_presence_request_encode_their_keys_as_bare_bytes() {
        let unreachable = Payload::Unreachable(Unreachable {
            v: Version::CURRENT,
            card: key_of(PINNED_KEY_BYTE),
            reporter: key_of(PINNED_SECOND_KEY_BYTE),
            ts: u64::from(PINNED_SEQ),
            mac: mac_of(PINNED_MAC_BYTE),
            sig: SignatureBytes([PINNED_SIGNATURE_BYTE; SIGNATURE_BYTES]),
        });
        let presence_request = Payload::PresenceRequest(PresenceRequest {
            v: Version::CURRENT,
            requester: key_of(PINNED_KEY_BYTE),
            seq: u64::from(PINNED_SEQ),
            mac: mac_of(PINNED_MAC_BYTE),
            sig: SignatureBytes([PINNED_SIGNATURE_BYTE; SIGNATURE_BYTES]),
        });

        assert_encodes_as(
            &unreachable,
            &[
                &[PAYLOAD_UNREACHABLE_INDEX, PROTOCOL_VERSION],
                &[PINNED_KEY_BYTE; PUBLIC_KEY_BYTES],
                &[PINNED_SECOND_KEY_BYTE; PUBLIC_KEY_BYTES],
                &[PINNED_SEQ],
                &[PINNED_MAC_BYTE; MAC_LEN],
                &[PINNED_SIGNATURE_BYTE; SIGNATURE_BYTES],
            ],
        );
        assert_encodes_as(
            &presence_request,
            &[
                &[PAYLOAD_PRESENCE_REQUEST_INDEX, PROTOCOL_VERSION],
                &[PINNED_KEY_BYTE; PUBLIC_KEY_BYTES],
                &[PINNED_SEQ],
                &[PINNED_MAC_BYTE; MAC_LEN],
                &[PINNED_SIGNATURE_BYTE; SIGNATURE_BYTES],
            ],
        );
    }

    #[test]
    fn spec_3_7_infrastructure_encodes_its_keys_as_bare_bytes() {
        let infrastructure = Payload::Infrastructure(Infrastructure {
            v: Version::CURRENT,
            host: key_of(PINNED_KEY_BYTE),
            relay: WireRelayUrl("r".to_owned()),
            addr: Addr::from_endpoint_report([], []),
            ts: u64::from(PINNED_SEQ),
            cert: SignatureBytes([PINNED_CERTIFICATE_BYTE; SIGNATURE_BYTES]),
            mac: mac_of(PINNED_MAC_BYTE),
            sig: SignatureBytes([PINNED_SIGNATURE_BYTE; SIGNATURE_BYTES]),
        });

        assert_encodes_as(
            &infrastructure,
            &[
                &[PAYLOAD_INFRASTRUCTURE_INDEX, PROTOCOL_VERSION],
                &[PINNED_KEY_BYTE; PUBLIC_KEY_BYTES],
                &[1, b'r'],
                &EMPTY_ADDR,
                &[PINNED_SEQ],
                &[PINNED_CERTIFICATE_BYTE; SIGNATURE_BYTES],
                &[PINNED_MAC_BYTE; MAC_LEN],
                &[PINNED_SIGNATURE_BYTE; SIGNATURE_BYTES],
            ],
        );
    }

    #[test]
    fn spec_3_3_an_invitations_debug_text_carries_no_secret_byte() {
        let invitation = Invitation {
            v: Version::CURRENT,
            network: "n".to_owned(),
            secret: secret_of(PINNED_SECRET_BYTE),
            owner: key_of(PINNED_SECOND_KEY_BYTE),
            hosts: Vec::new(),
        };

        let text = format!("{invitation:?}");

        assert!(!text.contains(&PINNED_SECRET_BYTE.to_string()), "{text}");
    }

    #[test]
    fn spec_3_13_host_addr_and_invitation_encode_their_keys_as_bare_bytes() {
        let host = HostAddr {
            v: Version::CURRENT,
            id: key_of(PINNED_KEY_BYTE),
            relay: WireRelayUrl("r".to_owned()),
        };
        let invitation = Invitation {
            v: Version::CURRENT,
            network: "n".to_owned(),
            secret: secret_of(PINNED_SECRET_BYTE),
            owner: key_of(PINNED_SECOND_KEY_BYTE),
            hosts: vec![host.clone()],
        };

        assert_encodes_as(
            &host,
            &[
                &[PROTOCOL_VERSION],
                &[PINNED_KEY_BYTE; PUBLIC_KEY_BYTES],
                &[1, b'r'],
            ],
        );
        assert_encodes_as(
            &invitation,
            &[
                &[PROTOCOL_VERSION, 1, b'n'],
                &[PINNED_SECRET_BYTE; KEY_LEN],
                &[PINNED_SECOND_KEY_BYTE; PUBLIC_KEY_BYTES],
                &[1, PROTOCOL_VERSION],
                &[PINNED_KEY_BYTE; PUBLIC_KEY_BYTES],
                &[1, b'r'],
            ],
        );
    }

    struct Seeded(Draws);

    impl Seeded {
        fn for_case(case: u64) -> Self {
            Self(Draws::seeded(case))
        }

        fn next_word(&mut self) -> u64 {
            self.0.below(NonZeroU64::MAX)
        }

        fn below(&mut self, bound: NonZeroUsize) -> usize {
            self.0.usize_below(bound)
        }

        fn flag(&mut self) -> bool {
            self.below(FLAG_VALUES) == 1
        }

        fn mac(&mut self) -> Mac {
            Mac::from_bytes(self.array())
        }

        fn public_key(&mut self) -> WirePublicKey {
            WirePublicKey::from_bytes(self.array())
        }

        fn secret(&mut self) -> NetworkSecret {
            NetworkSecret::from_bytes(self.array())
        }

        fn array<const N: usize>(&mut self) -> [u8; N] {
            std::array::from_fn(|_| self.0.byte())
        }

        fn signature(&mut self) -> SignatureBytes {
            SignatureBytes(self.array())
        }

        fn text(&mut self, longest: usize) -> String {
            const GLYPHS: [char; 5] = ['a', 'Z', 'é', '語', '🦀'];
            let length = self.0.usize_through(longest);
            (0..length).map(|_| self.0.pick(&GLYPHS)).collect()
        }

        fn maybe_text(&mut self) -> Option<String> {
            self.flag().then(|| self.text(HANDLE_CAP_CHARACTERS))
        }

        fn blob(&mut self, longest: usize) -> Vec<u8> {
            let length = self.0.usize_through(longest);
            (0..length).map(|_| self.array::<1>()[0]).collect()
        }

        fn relay(&mut self) -> WireRelayUrl {
            WireRelayUrl(relay_of_bytes(self.0.usize_through(MAX_RELAY_URL_BYTES)))
        }

        fn socket_addr(&mut self) -> SocketAddr {
            let port = u16::from_be_bytes(self.array());
            if self.flag() {
                SocketAddr::new(IpAddr::from(self.array::<4>()), port)
            } else {
                SocketAddr::new(IpAddr::from(self.array::<16>()), port)
            }
        }

        fn addr(&mut self) -> Addr {
            let relay_count = self.0.usize_through(MAX_RELAY_URLS_PER_ADDR);
            let direct_count = self.0.usize_through(MAX_DIRECT_ADDRS_PER_ADDR);
            Addr {
                relays: (0..relay_count).map(|_| self.relay()).collect(),
                direct: (0..direct_count).map(|_| self.socket_addr()).collect(),
            }
        }

        fn message(&mut self) -> Message {
            Message {
                v: Version::CURRENT,
                id: self.array(),
                to: self.public_key(),
                handle: self.text(HANDLE_CAP_CHARACTERS),
                attached: self.flag(),
                sent_at: self.next_word(),
                body: self.text(ROUND_TRIP_BODY_CAP_CHARACTERS),
                mac: self.mac(),
            }
        }

        fn file(&mut self) -> SentFile {
            SentFile {
                v: Version::CURRENT,
                id: self.array(),
                to: self.public_key(),
                handle: self.text(HANDLE_CAP_CHARACTERS),
                attached: self.flag(),
                sent_at: self.next_word(),
                name: self.text(ROUND_TRIP_BODY_CAP_CHARACTERS),
                contents: self.blob(ROUND_TRIP_PUBLIC_CAP_BYTES),
                mac: self.mac(),
            }
        }

        fn probe(&mut self) -> Probe {
            Probe {
                v: Version::CURRENT,
                nonce: self.array(),
                mac: self.mac(),
            }
        }

        fn introduce(&mut self) -> Introduce {
            Introduce {
                v: Version::CURRENT,
                handle: self.maybe_text(),
                public: self.blob(ROUND_TRIP_PUBLIC_CAP_BYTES),
                attached: self.flag(),
                addr: self.addr(),
                mac: self.mac(),
            }
        }

        fn message_ack(&mut self) -> MessageAck {
            MessageAck {
                v: Version::CURRENT,
                id: self.array(),
                accepted: self.flag(),
                attached: self.flag(),
                reason: self.maybe_text(),
            }
        }

        fn probe_ack(&mut self) -> ProbeAck {
            ProbeAck {
                v: Version::CURRENT,
                nonce: self.array(),
                attached: self.flag(),
                mac: self.mac(),
            }
        }

        fn introduce_ack(&mut self) -> IntroduceAck {
            IntroduceAck {
                v: Version::CURRENT,
                handle: self.maybe_text(),
                public: self.blob(ROUND_TRIP_PUBLIC_CAP_BYTES),
                attached: self.flag(),
                addr: self.addr(),
                mac: self.mac(),
            }
        }

        fn presence(&mut self) -> Presence {
            Presence {
                v: Version::CURRENT,
                card: self.public_key(),
                handle: self.text(HANDLE_CAP_CHARACTERS),
                public: self.blob(ROUND_TRIP_PUBLIC_CAP_BYTES),
                attached: self.flag(),
                addr: self.addr(),
                seq: self.next_word(),
                mac: self.mac(),
                sig: self.signature(),
            }
        }

        fn departure(&mut self) -> Departure {
            Departure {
                v: Version::CURRENT,
                card: self.public_key(),
                seq: self.next_word(),
                mac: self.mac(),
                sig: self.signature(),
            }
        }

        fn unreachable(&mut self) -> Unreachable {
            Unreachable {
                v: Version::CURRENT,
                card: self.public_key(),
                reporter: self.public_key(),
                ts: self.next_word(),
                mac: self.mac(),
                sig: self.signature(),
            }
        }

        fn infrastructure(&mut self) -> Infrastructure {
            Infrastructure {
                v: Version::CURRENT,
                host: self.public_key(),
                relay: self.relay(),
                addr: self.addr(),
                ts: self.next_word(),
                cert: self.signature(),
                mac: self.mac(),
                sig: self.signature(),
            }
        }

        fn presence_request(&mut self) -> PresenceRequest {
            PresenceRequest {
                v: Version::CURRENT,
                requester: self.public_key(),
                seq: self.next_word(),
                mac: self.mac(),
                sig: self.signature(),
            }
        }

        fn host_addr(&mut self) -> HostAddr {
            HostAddr {
                v: Version::CURRENT,
                id: self.public_key(),
                relay: self.relay(),
            }
        }

        fn invitation(&mut self) -> Invitation {
            let host_count = self.below(ROUND_TRIP_HOSTS_CAP).saturating_add(1);
            Invitation {
                v: Version::CURRENT,
                network: self.text(ROUND_TRIP_NETWORK_NAME_CAP_CHARACTERS),
                secret: self.secret(),
                owner: self.public_key(),
                hosts: (0..host_count).map(|_| self.host_addr()).collect(),
            }
        }
    }

    fn assert_every_case_round_trips<T: Wire + PartialEq + fmt::Debug>(
        generate: impl Fn(&mut Seeded) -> T,
    ) {
        for case in 0..ROUND_TRIP_CASES {
            let structure = generate(&mut Seeded::for_case(case));
            assert_eq!(decode::<T>(&encode(&structure).unwrap()), Ok(structure));
        }
    }

    #[test]
    fn spec_3_6_message_round_trips() {
        assert_every_case_round_trips(|seed| Request::Message(seed.message()));
    }

    #[test]
    fn spec_3_6_probe_round_trips() {
        assert_every_case_round_trips(|seed| Request::Probe(seed.probe()));
    }

    #[test]
    fn spec_3_6_introduce_round_trips() {
        assert_every_case_round_trips(|seed| Request::Introduce(seed.introduce()));
    }

    #[test]
    fn a_file_goes_to_a_member_a_file_round_trips() {
        assert_every_case_round_trips(|seed| Request::File(seed.file()));
    }

    #[test]
    fn a_file_goes_to_a_member_a_file_stands_behind_the_three_requests_of_before() {
        let seed = &mut Seeded::for_case(0);

        assert_eq!(
            variant_index_of(&Request::File(seed.file())),
            FILE_REQUEST_INDEX
        );
    }

    #[test]
    fn a_file_goes_to_a_member_point_5_the_largest_file_under_the_longest_names_fits_the_wire_limit()
     {
        const LONGEST_FILE_NAME_BYTES: usize = 255;
        let largest = Request::File(SentFile {
            handle: "\u{1f980}".repeat(HANDLE_CAP_CHARACTERS),
            sent_at: u64::MAX,
            name: "n".repeat(LONGEST_FILE_NAME_BYTES),
            contents: vec![0xff; MESSAGE_BODY_LIMIT_BYTES],
            ..Seeded::for_case(0).file()
        });

        assert!(encode(&largest).unwrap().len() <= SPEC_WIRE_LIMIT_BYTES);
    }

    #[test]
    fn spec_3_6_message_ack_round_trips() {
        assert_every_case_round_trips(|seed| Response::MessageAck(seed.message_ack()));
    }

    #[test]
    fn spec_3_6_probe_ack_round_trips() {
        assert_every_case_round_trips(|seed| Response::ProbeAck(seed.probe_ack()));
    }

    #[test]
    fn spec_3_6_introduce_ack_round_trips() {
        assert_every_case_round_trips(|seed| Response::IntroduceAck(seed.introduce_ack()));
    }

    #[test]
    fn spec_3_7_presence_round_trips() {
        assert_every_case_round_trips(|seed| Payload::Presence(seed.presence()));
    }

    #[test]
    fn spec_3_7_departure_round_trips() {
        assert_every_case_round_trips(|seed| Payload::Departure(seed.departure()));
    }

    #[test]
    fn spec_3_7_unreachable_round_trips() {
        assert_every_case_round_trips(|seed| Payload::Unreachable(seed.unreachable()));
    }

    #[test]
    fn spec_3_7_infrastructure_round_trips() {
        assert_every_case_round_trips(|seed| Payload::Infrastructure(seed.infrastructure()));
    }

    #[test]
    fn spec_3_7_presence_request_round_trips() {
        assert_every_case_round_trips(|seed| Payload::PresenceRequest(seed.presence_request()));
    }

    #[test]
    fn spec_3_13_host_addr_round_trips() {
        assert_every_case_round_trips(Seeded::host_addr);
    }

    #[test]
    fn spec_3_13_invitation_round_trips() {
        assert_every_case_round_trips(Seeded::invitation);
    }
}
