//! Where a node's endpoint is bound and what it announces: the UDP port and the addresses its user chose for it, if any, and why an endpoint was not bound there.

use std::fmt;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::num::NonZeroU16;
use std::str::FromStr;

use iroh::endpoint::{BindError, Builder, InvalidSocketAddr, PortmapperConfig};
use iroh::{Endpoint, PublicKey};

use super::loopback::{ANY_LOOPBACK_SOCKET, LoopbackPort, loopback_ports_of};
use crate::wire::{MAX_DIRECT_ADDRS_PER_ADDR, is_link_local_v6};

/// The number of the operating system's error for an address family it does not have, `EAFNOSUPPORT`.
const ADDRESS_FAMILY_NOT_SUPPORTED: i32 = if cfg!(target_os = "linux") { 97 } else { 47 };

/// Where a node's endpoint is bound: on every address of its machine, for members of any machine, or on 127.0.0.1 alone, for the members of a network without a host.
#[derive(Debug, Clone)]
pub enum EndpointPlacement {
    OnEveryAddress(ChosenPlacement),
    OnLoopbackAlone,
}

impl Default for EndpointPlacement {
    fn default() -> Self {
        Self::OnEveryAddress(ChosenPlacement::default())
    }
}

/// Which UDP port an endpoint on every address binds and what it announces, as its user chose them; the default leaves every port to the operating system and announces what the endpoint finds by itself.
#[derive(Debug, Clone, Default)]
pub struct ChosenPlacement {
    pub udp_port: Option<NonZeroU16>,
    pub announced: AnnouncedAddresses,
}

/// An address a node announces as given: an IP address and a port a peer can dial, whether or not anything answers there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnnouncedAddress(SocketAddr);

/// Why a text is no address a node can announce.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressNotAnnounced {
    NotAnIpAddressAndPort,
    Unspecified,
    LinkLocalIpv6,
    PortZero,
}

impl fmt::Display for AddressNotAnnounced {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::NotAnIpAddressAndPort => {
                "an announced address is an IP address and a port, such as 203.0.113.7:4242 or [2001:db8::7]:4242, never a host name"
            }
            Self::Unspecified => "no peer can dial an unspecified address",
            Self::LinkLocalIpv6 => {
                "no peer can dial a link-local IPv6 address, whose interface an announcement does not carry"
            }
            Self::PortZero => "no peer can dial port 0",
        })
    }
}

impl std::error::Error for AddressNotAnnounced {}

impl FromStr for AnnouncedAddress {
    type Err = AddressNotAnnounced;

    fn from_str(text: &str) -> Result<Self, AddressNotAnnounced> {
        let address: SocketAddr = text
            .parse()
            .map_err(|_unparsed| AddressNotAnnounced::NotAnIpAddressAndPort)?;
        if address.ip().to_canonical().is_unspecified() {
            Err(AddressNotAnnounced::Unspecified)
        } else if is_link_local_v6(&address) {
            Err(AddressNotAnnounced::LinkLocalIpv6)
        } else if address.port() == 0 {
            Err(AddressNotAnnounced::PortZero)
        } else {
            Ok(Self(address))
        }
    }
}

/// The addresses a node announces in the order given, no more than one wire address carries.
#[derive(Debug, Clone, Default)]
pub struct AnnouncedAddresses(Vec<SocketAddr>);

/// More announced addresses than one wire address carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooManyAnnounced {
    given: usize,
}

impl fmt::Display for TooManyAnnounced {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "a member announces at most {MAX_DIRECT_ADDRS_PER_ADDR} addresses, and {} were given",
            self.given
        )
    }
}

impl TryFrom<Vec<AnnouncedAddress>> for AnnouncedAddresses {
    type Error = TooManyAnnounced;

    fn try_from(given: Vec<AnnouncedAddress>) -> Result<Self, TooManyAnnounced> {
        if given.len() > MAX_DIRECT_ADDRS_PER_ADDR {
            return Err(TooManyAnnounced { given: given.len() });
        }
        Ok(Self(given.into_iter().map(|address| address.0).collect()))
    }
}

impl AnnouncedAddresses {
    /// Whether no address is to be announced.
    pub(crate) const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Every announced address, in the order given, then each address found that is not among them.
    pub(super) fn before(&self, found: impl IntoIterator<Item = SocketAddr>) -> Vec<SocketAddr> {
        let mut addresses = self.0.clone();
        addresses.extend(
            found
                .into_iter()
                .filter(|address| !self.0.contains(address)),
        );
        addresses
    }
}

/// A UDP port another process holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeldPort(pub NonZeroU16);

impl fmt::Display for HeldPort {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "another process holds UDP port {}", self.0)
    }
}

/// Why an endpoint was not bound: its chosen port is held, whether this machine has IPv6 could not be learned, or iroh refused the bind for another reason.
#[derive(Debug)]
pub enum EndpointNotBound {
    PortHeld(HeldPort),
    Ipv6Unknown(io::Error),
    AddressRefused(InvalidSocketAddr),
    Refused(BindError),
}

impl fmt::Display for EndpointNotBound {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PortHeld(held) => held.fmt(formatter),
            Self::Ipv6Unknown(source) => {
                write!(
                    formatter,
                    "whether this machine has IPv6 is not known: {source}"
                )
            }
            Self::AddressRefused(source) => source.fmt(formatter),
            Self::Refused(source) => source.fmt(formatter),
        }
    }
}

impl EndpointPlacement {
    /// The ports the next endpoint is to be bound on in place of one that had these, none where its user chose the port.
    pub(super) fn lets_a_rebind_keep(&self, ports: PortsHad) -> Option<PortsHad> {
        match self {
            Self::OnEveryAddress(chosen) => chosen.udp_port.is_none().then_some(ports),
            Self::OnLoopbackAlone => Some(ports),
        }
    }

    /// The addresses its user has the endpoint announce, none for one on loopback alone.
    pub(super) fn announced(&self) -> AnnouncedAddresses {
        match self {
            Self::OnEveryAddress(chosen) => chosen.announced.clone(),
            Self::OnLoopbackAlone => AnnouncedAddresses::default(),
        }
    }
}

impl ChosenPlacement {
    /// Binds the endpoint on every address of the machine, at the chosen port if any, and then on the ports given.
    pub(super) async fn bind(
        &self,
        builder: Builder,
        on_ports: impl FnOnce(Builder) -> Result<Builder, EndpointNotBound>,
    ) -> Result<Endpoint, EndpointNotBound> {
        on_ports(self.place(builder, bind_any_ipv6_port)?)?
            .bind()
            .await
            .map_err(|refusal| self.not_bound(refusal))
    }

    /// The builder told each announced address and bound to the chosen port on IPv4 and, where a probe finds IPv6 on this machine, on IPv6, both of them required, or to any port, unprobed, when none is chosen.
    fn place(
        &self,
        builder: Builder,
        probe_ipv6: impl FnOnce() -> io::Result<()>,
    ) -> Result<Builder, EndpointNotBound> {
        let builder = self
            .announced
            .0
            .iter()
            .fold(builder, |builder, address| builder.external_addr(*address));
        let Some(port) = self.udp_port else {
            return Ok(builder);
        };
        let on_ipv4 = builder
            .bind_addr((Ipv4Addr::UNSPECIFIED, port.get()))
            .map_err(EndpointNotBound::AddressRefused)?;
        if has_ipv6(probe_ipv6()).map_err(EndpointNotBound::Ipv6Unknown)? {
            on_ipv4
                .bind_addr((Ipv6Addr::UNSPECIFIED, port.get()))
                .map_err(EndpointNotBound::AddressRefused)
        } else {
            Ok(on_ipv4)
        }
    }

    /// Why the bind iroh refused failed: the chosen port is held, or whatever iroh says.
    fn not_bound(&self, refusal: BindError) -> EndpointNotBound {
        match (self.udp_port, &refusal) {
            (Some(port), BindError::Sockets { source, .. })
                if source.kind() == io::ErrorKind::AddrInUse =>
            {
                EndpointNotBound::PortHeld(HeldPort(port))
            }
            _ => EndpointNotBound::Refused(refusal),
        }
    }
}

/// The UDP ports an endpoint had, one for each family, none for a family it had no socket on or whose port is left to the operating system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PortsHad {
    ipv4: Option<NonZeroU16>,
    ipv6: Option<NonZeroU16>,
}

impl PortsHad {
    /// The ports of an endpoint's bound sockets.
    pub(super) fn of(bound: &[SocketAddr]) -> Self {
        let port_on = |is_of_the_family: fn(&SocketAddr) -> bool| {
            bound
                .iter()
                .find(|socket| is_of_the_family(socket))
                .and_then(|socket| NonZeroU16::new(socket.port()))
        };
        Self {
            ipv4: port_on(SocketAddr::is_ipv4),
            ipv6: port_on(SocketAddr::is_ipv6),
        }
    }

    /// Whether the endpoint had the card's port.
    fn has_on_ipv4(self, port: LoopbackPort) -> bool {
        self.ipv4.map(NonZeroU16::get) == Some(port.socket().port())
    }

    /// The ports to try in turn: both, then each alone, for one of them may be held.
    pub(super) const fn both_then_each_alone(self) -> [Self; 3] {
        [
            self,
            Self { ipv6: None, ..self },
            Self { ipv4: None, ..self },
        ]
    }

    /// The builder bound to these ports, both of them required, and to any port on a family that has none here.
    pub(super) fn place(self, builder: Builder) -> Result<Builder, EndpointNotBound> {
        let sockets = [
            self.ipv4
                .map(|port| SocketAddr::from((Ipv4Addr::UNSPECIFIED, port.get()))),
            self.ipv6
                .map(|port| SocketAddr::from((Ipv6Addr::UNSPECIFIED, port.get()))),
        ];
        sockets
            .into_iter()
            .flatten()
            .try_fold(builder, Builder::bind_addr)
            .map_err(EndpointNotBound::AddressRefused)
    }
}

/// Binds an endpoint of the card on 127.0.0.1 alone, on the first of the card's ports that can be bound, the one the last endpoint had before the others, or on any free port when none can: the others of the network dial the card at its own ports alone.
pub(super) async fn bind_on_loopback(
    card: &PublicKey,
    ports_had: Option<PortsHad>,
    fresh_builder: impl Fn() -> Builder,
) -> Result<Endpoint, EndpointNotBound> {
    let mut ports = loopback_ports_of(card);
    ports.sort_by_key(|port| !ports_had.is_some_and(|had| had.has_on_ipv4(*port)));
    for port in ports {
        if let Ok(endpoint) = bind_on_loopback_socket(fresh_builder(), port.socket()).await {
            return Ok(endpoint);
        }
    }
    bind_on_loopback_socket(fresh_builder(), ANY_LOOPBACK_SOCKET).await
}

/// Binds the endpoint on that one socket, asking no gateway to forward to it.
async fn bind_on_loopback_socket(
    builder: Builder,
    socket: SocketAddr,
) -> Result<Endpoint, EndpointNotBound> {
    builder
        .clear_ip_transports()
        .portmapper_config(PortmapperConfig::Disabled)
        .bind_addr(socket)
        .map_err(EndpointNotBound::AddressRefused)?
        .bind()
        .await
        .map_err(EndpointNotBound::Refused)
}

/// Binds any free port on IPv6 and releases it at once, which a machine without IPv6 refuses.
fn bind_any_ipv6_port() -> io::Result<()> {
    UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0)).map(drop)
}

/// Whether the machine has IPv6, by what a probe of it answered: an error that names no missing address family or address says nothing of it, and stays an error.
fn has_ipv6(probed: io::Result<()>) -> io::Result<bool> {
    match probed {
        Ok(()) => Ok(true),
        Err(refusal)
            if refusal.raw_os_error() == Some(ADDRESS_FAMILY_NOT_SUPPORTED)
                || refusal.kind() == io::ErrorKind::AddrNotAvailable =>
        {
            Ok(false)
        }
        Err(refusal) => Err(refusal),
    }
}

#[cfg(test)]
pub mod tests {
    use std::collections::BTreeSet;
    use std::sync::Mutex;

    use iroh::SecretKey;
    use iroh::endpoint::presets;

    use super::*;
    use crate::crypto::{KEY_LEN, NetworkKeys, NetworkSecret};
    use crate::net::direct::tests::unrecorded_register;
    use crate::net::endpoint::NodeEndpoint;
    use crate::seeded_draws::Draws;
    use crate::udp_port_for_one_test::udp_port_for_one_test;

    const PORTS_OF_A_CARD: usize = 3;
    /// The lowest port the test's cards derive, above every port `udp_port_for_one_test` gives another test.
    const LOWEST_PORT_OF_A_TEST_CARD: u16 = 30_000;

    /// The ports of every card given out so far, so no two tests of one run hold a port of each other's card.
    static PORTS_GIVEN_OUT: Mutex<BTreeSet<u16>> = Mutex::new(BTreeSet::new());

    /// A card no other test has, drawn from this process's id and the seed, whose three ports nobody holds now and no test that chooses a port and no other card given out can hold.
    pub(crate) fn card_with_ports_of_its_own(seed: u64) -> SecretKey {
        let mut draws = Draws::seeded(u64::from(std::process::id()).rotate_left(32) ^ seed);
        std::iter::repeat_with(|| SecretKey::from_bytes(&[(); KEY_LEN].map(|()| draws.byte())))
            .find(|card| ports_were_given_out(&card.public()))
            .unwrap()
    }

    /// Whether the card's three ports differ, no other test can hold one of them and nobody does now, and they are now given out to the card.
    fn ports_were_given_out(card: &PublicKey) -> bool {
        let ports: BTreeSet<u16> = loopback_ports_of(card)
            .map(|port| port.socket().port())
            .into();
        let mut given_out = PORTS_GIVEN_OUT.lock().unwrap();
        let are_free = ports.len() == PORTS_OF_A_CARD
            && ports.first() >= Some(&LOWEST_PORT_OF_A_TEST_CARD)
            && ports.is_disjoint(&given_out)
            && ports
                .iter()
                .all(|port| UdpSocket::bind((Ipv4Addr::UNSPECIFIED, *port)).is_ok());
        if are_free {
            given_out.extend(ports);
        }
        are_free
    }

    /// An endpoint of the card bound as in a network without a host.
    async fn bound_on_loopback(card: SecretKey) -> NodeEndpoint {
        NodeEndpoint::bind(
            card,
            *NetworkKeys::derive(&NetworkSecret::from_bytes([1; KEY_LEN])).gate_key(),
            crate::net::way_to_relays::WayOut::default(),
            |_nonce| {},
            |_closing| {},
            unrecorded_register(),
            EndpointPlacement::OnLoopbackAlone,
        )
        .await
        .unwrap()
    }

    /// The port of the one socket the endpoint has, which is on 127.0.0.1.
    fn loopback_port_of(bound: &NodeEndpoint) -> u16 {
        let [socket] = bound.endpoint().direct_addresses()[..] else {
            panic!("not one address: {:?}", bound.endpoint().direct_addresses());
        };
        assert_eq!(socket.ip(), Ipv4Addr::LOCALHOST);
        socket.port()
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_2_an_endpoint_binds_the_first_port_of_its_card_no_other_socket_holds_and_any_port_when_all_are_held()
     {
        let mut case = 0;
        for holder in [Ipv4Addr::LOCALHOST, Ipv4Addr::UNSPECIFIED] {
            for held in 0..=3 {
                case += 1;
                let card = card_with_ports_of_its_own(case);
                let ports = loopback_ports_of(&card.public()).map(|port| port.socket().port());
                let _strangers: Vec<UdpSocket> = ports[..held]
                    .iter()
                    .map(|port| UdpSocket::bind((holder, *port)).unwrap())
                    .collect();

                let bound = bound_on_loopback(card).await;

                let port = loopback_port_of(&bound);
                match ports.get(held) {
                    Some(first_free) => assert_eq!(port, *first_free, "{held} held"),
                    None => assert!(!ports.contains(&port), "{port} is held"),
                }
            }
        }
    }

    #[tokio::test]
    async fn a_rebind_keeps_its_ports_5_an_endpoint_on_loopback_is_rebound_on_the_port_of_its_card_it_had_and_on_the_first_when_it_had_none()
     {
        for held in 0..=PORTS_OF_A_CARD {
            let card = card_with_ports_of_its_own(200);
            let ports = loopback_ports_of(&card.public()).map(|port| port.socket().port());
            let strangers: Vec<UdpSocket> = ports[..held]
                .iter()
                .map(|port| UdpSocket::bind((Ipv4Addr::LOCALHOST, *port)).unwrap())
                .collect();
            let bound = bound_on_loopback(card).await;
            drop(strangers);

            let rebound = bound.released().await.bind(&BTreeSet::new()).await.unwrap();

            let kept = ports.get(held).unwrap_or(&ports[0]);
            assert_eq!(loopback_port_of(&rebound), *kept, "{held} held at first");
        }
    }

    /// The numbers of the operating system's errors for an address family it does not have and for an address no interface has, `EAFNOSUPPORT` and `EADDRNOTAVAIL`.
    const IPV6_ABSENT_ERRORS: [i32; 2] = if cfg!(target_os = "linux") {
        [97, 99]
    } else {
        [47, 49]
    };
    /// The numbers of the operating system's errors, all of macOS's and most of Linux's.
    const ERROR_NUMBERS: std::ops::RangeInclusive<i32> = 1..=106;

    fn placement_on(port: NonZeroU16) -> ChosenPlacement {
        ChosenPlacement {
            udp_port: Some(port),
            ..ChosenPlacement::default()
        }
    }

    #[tokio::test]
    async fn member_wishes_decision_6_a_machine_without_ipv6_binds_the_port_on_ipv4_alone() {
        for number in IPV6_ABSENT_ERRORS {
            let port = udp_port_for_one_test();

            let endpoint = placement_on(port)
                .place(Endpoint::builder(presets::Minimal), || {
                    Err(io::Error::from_raw_os_error(number))
                })
                .unwrap()
                .bind()
                .await
                .unwrap();

            let on_the_port: Vec<SocketAddr> = endpoint
                .bound_sockets()
                .into_iter()
                .filter(|bound| bound.port() == port.get())
                .collect();
            assert_eq!(
                on_the_port,
                [SocketAddr::from((Ipv4Addr::UNSPECIFIED, port.get()))],
                "error {number}"
            );
        }
    }

    #[test]
    fn member_wishes_decision_6_a_probe_error_that_does_not_say_ipv6_is_absent_refuses_the_bind() {
        for number in ERROR_NUMBERS.filter(|number| !IPV6_ABSENT_ERRORS.contains(number)) {
            let placed = placement_on(udp_port_for_one_test())
                .place(Endpoint::builder(presets::Minimal), || {
                    Err(io::Error::from_raw_os_error(number))
                });

            assert!(
                matches!(&placed, Err(EndpointNotBound::Ipv6Unknown(source)) if source.raw_os_error() == Some(number)),
                "error {number} was taken for a machine without IPv6"
            );
        }
    }
}
